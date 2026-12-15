//! State checks, event delivery, and memory writes shared by the Backend impl.

use super::*;

impl MacOSBackend
{
    pub(super) fn invalid_state(&self, what: &str) -> BackendError
    {
        let state = match self.state {
            BackendState::NoProcess => "there is no process",
            BackendState::Stopped => "the target is stopped",
            BackendState::Running => "the target is running",
        };
        BackendError::InvalidState(format!("{what} is not allowed while {state}"))
    }

    pub(super) fn require_stopped(&self, what: &str) -> BackendResult<()>
    {
        if self.state == BackendState::Stopped {
            Ok(())
        } else {
            Err(self.invalid_state(what))
        }
    }

    /// Drop everything cached for the current stop: memory pages and thread registers.
    /// Called wherever the target may run, a stop is delivered, or thread state changes.
    pub(super) fn clear_stop_caches(&mut self)
    {
        self.memory_cache.clear();
        self.register_cache.clear();
    }

    /// The registers of `thread`, from this stop's cache when it was read already.
    pub(super) fn cached_registers(&mut self, thread: ThreadId, port: thread_act_t) -> BackendResult<Registers>
    {
        if let Some(registers) = self.register_cache.get(&thread) {
            return Ok(registers.clone());
        }
        let registers = read_registers_for_port(self.architecture, port).map_err(backend_error)?;
        self.register_cache.insert(thread, registers.clone());
        Ok(registers)
    }

    /// The port of `thread`, refreshing the thread list once if it is not known yet.
    pub(super) fn thread_port(&mut self, thread: ThreadId) -> BackendResult<thread_act_t>
    {
        let port = thread_act_t::try_from(thread.raw())
            .map_err(|_| BackendError::NotFound(format!("thread {} does not exist", thread.raw())))?;
        if !self.threads.contains(&port) {
            self.threads = threads::ThreadManager::refresh_thread_list(self.task, &self.threads).map_err(backend_error)?;
        }
        if self.threads.contains(&port) {
            Ok(port)
        } else {
            Err(BackendError::NotFound(format!(
                "thread {thread} is not part of process {}",
                self.pid
            )))
        }
    }

    /// Record that `event` was returned by `wait` and update the state.
    ///
    /// A thread the event names that is not in the thread list yet (it started after the
    /// last enumeration) is added now, while the exception loop still holds the message's
    /// right to it: the backend's own right keeps the port name, which is the
    /// [`ThreadId`], valid after the loop releases its right on resume.
    ///
    /// A non-terminal stop ends the resume before it: the whole task is `task_suspend`ed,
    /// so the `thread_suspend`s of that resume are balanced now, and the single-step bit
    /// of every thread it asked to step is cleared (cancelling a step that did not
    /// complete).
    pub(super) fn deliver(&mut self, event: StopEvent) -> StopEvent
    {
        self.pending_interrupt = false;
        self.clear_stop_caches();
        if !event.is_terminal() {
            self.undo_thread_actions();
            // Clearing step bits changes the saved `PSTATE.SS`; nothing read before it stays.
            self.register_cache.clear();
        }
        if let Some(thread) = event.thread()
            && let Ok(port) = thread_act_t::try_from(thread.raw())
            && !self.threads.contains(&port)
            && let Ok(threads) = threads::ThreadManager::refresh_thread_list(self.task, &self.threads)
        {
            self.threads = threads;
        }
        if event.is_terminal() {
            self.exit_watcher = None;
            let _ = self.stop_exception_handler(false);
            self.release_ports();
        } else {
            self.state = BackendState::Stopped;
        }
        event
    }

    /// Whether `event` is a completed step raised again: a [`StopEvent::SingleStep`] of a
    /// thread the running resume did not ask to step, at the pc where the stop `wait`
    /// returned last was that same thread's completed step.
    ///
    /// While a hardware watchpoint is set, XNU can raise a thread's completed
    /// single-step exception a second time when the next resume lets it run, before it
    /// executes an instruction, although the step bit was cleared when the step was
    /// delivered (#1009: a step over a breakpoint, then a continue, stopped as a step).
    /// Such a stop answers no request: `wait` resumes past it.
    pub(super) fn is_repeated_step(&self, event: &StopEvent) -> bool
    {
        let StopEvent::SingleStep { thread } = event else {
            return false;
        };
        let Some((port, pc)) = self.last_step else {
            return false;
        };
        u64::from(port) == thread.raw()
            && !self.stepping_threads.contains(&port)
            && read_registers_for_port(self.architecture, port).is_ok_and(|registers| registers.pc.value() == pc)
    }

    /// Start the last resume's request again after a repeated step was delivered, without
    /// its signals (that resume delivered them), `pause` after the repeated exception.
    /// Returns whether the target runs again, or a stop that came meanwhile is queued for
    /// `wait`; on any other failure the repeated step is reported as it is.
    ///
    /// Resumed at once, the thread takes the same exception again, often several times in
    /// a row; after a pause of a millisecond it ran on every time (#1009), so the pause
    /// starts there and doubles with each repeat.
    pub(super) fn resume_past_repeated_step(&mut self, pause: Duration) -> bool
    {
        let Some(mut request) = self.last_resume.clone() else {
            return false;
        };
        request.signals.clear();
        tracing::debug!(pid = %self.pid, ?pause, "resuming past a repeated single-step exception");
        thread::sleep(pause);
        match Backend::resume(self, &request) {
            Ok(()) | Err(BackendError::StopPending) => true,
            Err(error) => {
                tracing::warn!("could not resume past a repeated single-step exception: {error}");
                false
            }
        }
    }

    /// Remember where a completed step that `wait` returns left its thread (see
    /// `is_repeated_step`); any other stop forgets it.
    pub(super) fn note_step(&mut self, event: &StopEvent)
    {
        self.last_step = match event {
            // `deliver` made the backend *Stopped*, so this read is the stop's cached one.
            StopEvent::SingleStep { thread } => thread_act_t::try_from(thread.raw()).ok().and_then(|port| {
                self.cached_registers(*thread, port)
                    .ok()
                    .map(|registers| (port, registers.pc.value()))
            }),
            _ => None,
        };
    }

    /// Publish a batch the exception loop holds behind a failed `task_suspend` (#191),
    /// for a resume that must be refused because of it; returns that refusal.
    ///
    /// The target is stopped, so the backend already holds the task suspended (an
    /// interrupt whose `Interrupted` raced the batch, or the stop before it). One of
    /// those suspends is handed to the loop as an interrupt's would be
    /// ([`ExceptionSharedState::interrupt_suspend`]): the loop publishes the held batch
    /// with it as the stop, without a `task_suspend` of its own. The first event it
    /// publishes is peeked for the next `wait`. A suspend is taken here only if the
    /// backend holds none; its failure is returned instead of the refusal.
    pub(super) fn publish_held_batch(&mut self) -> BackendError
    {
        {
            let mut shared = lock_shared(&self.exception_state);
            if shared.held_unsuspended && !shared.interrupt_suspend {
                if shared.suspends == 0 {
                    // SAFETY: `self.task` is the send right this backend holds.
                    let kr = unsafe { task_suspend(self.task) };
                    if kr != KERN_SUCCESS {
                        return mach_error(kr, "task_suspend failed");
                    }
                    shared.suspends += 1;
                }
                shared.interrupt_suspend = true;
            }
        }
        exception::wake_loop(self.exception_port);
        if self.peeked.is_empty()
            && let Some(event) = self
                .events_rx
                .as_ref()
                .and_then(|rx| rx.recv_timeout(EXCEPTION_REPLY_TIMEOUT).ok())
        {
            self.peeked.push_back(event);
        }
        BackendError::StopPending
    }

    /// Take a queued event (or queued failure) without blocking.
    pub(super) fn try_next_event(&mut self) -> Option<LoopEvent>
    {
        self.peeked
            .pop_front()
            .or_else(|| self.events_rx.as_ref().and_then(|rx| rx.try_recv().ok()))
    }

    /// Check `request` against what this backend supports.
    ///
    /// Every action is supported. A signal must name a thread holding a soft-signal
    /// exception that does not stay suspended (`Unsupported` otherwise), and a thread
    /// named in `thread_actions` must exist (`NotFound` otherwise).
    pub(super) fn check_resume_request(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        for (thread, signal) in &request.signals {
            if request.action_for(*thread) == ThreadAction::Suspend {
                return Err(BackendError::Unsupported(format!(
                    "a signal cannot be passed to thread {} while it stays suspended",
                    thread.raw()
                )));
            }
            if !lock_shared(&self.exception_state)
                .soft_signals
                .iter()
                .any(|&(port, _)| thread.raw() == u64::from(port))
            {
                return Err(BackendError::Unsupported(
                    "signal injection requires a held soft-signal exception".into(),
                ));
            }
            if !(0..32).contains(signal) {
                return Err(BackendError::Unsupported(format!("invalid signal {signal}")));
            }
        }
        for (thread, _) in &request.thread_actions {
            self.thread_port(*thread)?;
        }
        Ok(())
    }

    /// Write `data` at `address`, all or nothing (see [`write_memory_all_or_nothing`]).
    pub(super) fn write_target_memory(&mut self, address: Address, data: &[u8]) -> Result<()>
    {
        #[cfg(any(test, feature = "test-util"))]
        let result = if self.fail_memory_store.swap(false, Ordering::Relaxed) {
            Err(DebuggerError::Backend(BackendError::Os {
                code: -1,
                message: "injected memory store failure".into(),
            }))
        } else {
            write_memory_all_or_nothing(self.task, address, data)
        };
        #[cfg(not(any(test, feature = "test-util")))]
        let result = write_memory_all_or_nothing(self.task, address, data);
        self.memory_cache.invalidate_range(address, data.len());
        result
    }

    /// An engine write. A write over a birth trap updates the instruction that trap
    /// stands for and keeps the trap, but only once the target has accepted the bytes.
    ///
    /// The shared state stays locked from the plan to the commit, so the exception loop
    /// cannot arm, disarm or rewrite a birth site in between.
    pub(super) fn write_engine_memory(&mut self, address: Address, data: &[u8]) -> Result<()>
    {
        let shared = Arc::clone(&self.exception_state);
        let mut state = lock_shared(&shared);
        let Some(write) = state.birth.plan_engine_write(address.value(), data) else {
            drop(state);
            return self.write_target_memory(address, data);
        };
        self.write_target_memory(address, &write.bytes)?;
        state.birth.commit_engine_write(write);
        Ok(())
    }
}
