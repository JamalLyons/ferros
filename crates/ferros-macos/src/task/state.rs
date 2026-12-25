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
        self.program_lives.set(false);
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

    /// Whether the program this backend holds is gone and its last stop not taken yet: the
    /// process replaced it (see `exception/exec.rs`), or is ending.
    pub(super) fn program_is_gone(&self) -> bool
    {
        let shared = lock_shared(&self.exception_state);
        !shared.dead
            && (shared.new_task.is_some()
                || crate::lifecycle::task_is_dead(self.task)
                || (shared.execs.unfollowed() && crate::lifecycle::task_is_ending(self.task)))
    }

    /// Wait for the end of a program that is gone to be settled: a stop of the new one, or
    /// the end of the process, is on its way to `wait`.
    ///
    /// # Errors
    ///
    /// [`BackendError::Unsupported`] when neither comes: the new program runs on where no
    /// debugger can reach it.
    pub(super) fn await_new_program(&self) -> BackendResult<()>
    {
        let mut out_of_reach = None;
        wait_until(PROGRAM_END_TIMEOUT, || {
            let shared = lock_shared(&self.exception_state);
            out_of_reach = shared.execs.out_of_reach();
            out_of_reach.is_some() || shared.dead || shared.new_task.is_some()
        });
        out_of_reach.map_or(Ok(()), |why| Err(BackendError::Unsupported(why)))
    }

    /// How many of the threads listed last still run or wait.
    fn live_threads(&self) -> usize
    {
        self.threads
            .iter()
            .filter(|&&port| !crate::lifecycle::thread_is_ending(port))
            .count()
    }

    /// Why a call on the target failed: `error`, unless there is no such program any more
    /// and `wait` has a stop to say so.
    ///
    /// The program goes in steps, while this backend believes it stopped: its threads end,
    /// then its memory, its task, and the names of both. A failure in between waits for the
    /// last step.
    pub(super) fn target_error(&self, error: BackendError) -> BackendError
    {
        let thread_ends =
            matches!(error, BackendError::Os { code, .. } if code == i64::from(mach2::kern_return::KERN_TERMINATED));
        if thread_ends || crate::lifecycle::task_is_ending(self.task) {
            self.wait_until_gone(PROGRAM_END_TIMEOUT);
        }
        if self.program_is_gone() {
            tracing::debug!("a call for a program that is gone failed: {error}");
            BackendError::StopPending
        } else {
            error
        }
    }

    /// [`target_error`](Self::target_error) of a call on threads. One that is missing beside
    /// the last one may be the first sign, or have ended by itself: that wait is short, and
    /// made once in a stop.
    pub(super) fn thread_error(&self, error: BackendError) -> BackendError
    {
        let missing = match &error {
            BackendError::NotFound(_) => true,
            BackendError::Os { code, .. } => *code == i64::from(mach2::message::MACH_SEND_INVALID_DEST),
            _ => false,
        };
        if missing && !self.program_lives.replace(true) && self.live_threads() <= 1 {
            self.wait_until_gone(LONE_THREAD_TIMEOUT);
        }
        self.target_error(error)
    }

    /// A process that is known to be dead needs no wait: its terminal event is queued.
    fn wait_until_gone(&self, timeout: Duration)
    {
        wait_until(timeout, || self.program_is_gone() || lock_shared(&self.exception_state).dead);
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
    ///
    /// [`StopEvent::Exec`] first moves the backend on to the new program's task.
    pub(super) fn deliver(&mut self, event: StopEvent) -> StopEvent
    {
        if matches!(event, StopEvent::Exec { .. }) {
            self.adopt_new_task();
        }
        self.pending_interrupt = false;
        self.interrupt_owed = false;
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

    /// Take over the task an `exec` gave the process (see `exception/exec.rs`), if the
    /// exception loop found one: every right, cache and record of the old task goes.
    ///
    /// Called when `wait` returns the event, and before a teardown, which must act on the
    /// process as it is now. Until then calls reach only the old, dead task.
    pub(super) fn adopt_new_task(&mut self)
    {
        let Some(new_task) = lock_shared(&self.exception_state).new_task.take() else {
            return;
        };
        tracing::debug!(pid = %self.pid, "taking over the task of the new program");
        let old_task = std::mem::replace(&mut self.task, new_task.into_port());
        // The old threads are gone: there is nothing to resume, only names to release.
        self.suspended_threads.clear();
        self.stepping_threads.clear();
        match threads::ThreadManager::refresh_thread_list(self.task, &self.threads) {
            Ok(threads) => self.threads = threads,
            Err(error) => tracing::debug!("could not list the new program's threads: {error}"),
        }
        // SAFETY: the backend owned this right and has just replaced it.
        unsafe {
            let _ = ffi::mach_port_deallocate(mach_task_self(), old_task);
        }
        self.architecture = process_architecture(self.pid.raw() as libc::pid_t).unwrap_or(self.architecture);
        self.last_resume = None;
        self.debug_registers = crate::registers::DebugRegisters::default();
        self.mapped_uuids.clear();
        self.clear_stop_caches();
    }

    /// Whether `event` is a stray step: a [`StopEvent::SingleStep`] of a thread the last
    /// resume did not ask to step.
    ///
    /// A CPU that keeps a cleared step bit loaded raises a completed step again after the
    /// next resume. Usually the thread has not executed an instruction since (#1009: a
    /// step over a breakpoint, then a continue, stopped as a step), but it can also have
    /// run on and trap anywhere later, as when it wakes from a sleep (#1361). So the
    /// request decides, not the pc. Such a stop answers no request: `wait` resumes past it.
    ///
    /// The known cause, a debug state changed in place while a hardware watchpoint or
    /// breakpoint is set, is gone since #1430 (see `replace_debug_state` in
    /// `registers/debug.rs`); this stays for a step bit set or kept in any other way.
    ///
    /// The request, not `stepping_threads`: that list is emptied when the first stop of a
    /// batch is delivered, and a requested step can be a later one of that batch.
    pub(super) fn is_stray_step(&self, event: &StopEvent) -> bool
    {
        let StopEvent::SingleStep { thread } = event else {
            return false;
        };
        self.last_resume
            .as_ref()
            .is_some_and(|request| request.action_for(*thread) != ThreadAction::Step)
    }

    /// Queue an `Interrupted` unless a stop is queued already, for a target that stays
    /// stopped after its stray step was dropped, so the caller of `wait` learns of it:
    /// `interrupt` counted on that step's exception as its stop, or only failures are
    /// queued behind it.
    pub(super) fn ensure_stop_queued(&mut self)
    {
        if let Some(rx) = self.events_rx.as_ref() {
            self.peeked.extend(rx.try_iter());
        }
        let stop_queued = self
            .peeked
            .iter()
            .any(|event| event.as_ref().is_ok_and(|event| !self.is_stray_step(event)));
        if !stop_queued {
            self.peeked.push_back(Ok(StopEvent::Interrupted { thread: None }));
        }
    }

    /// Refuse a resume with `refusal`, unless the event it is refused for is a stray step:
    /// `wait` would drop that one, and its caller would wait for a stop that never comes,
    /// with the target still stopped. Drop it here and resume again.
    ///
    /// Nothing of the refused resume may be left in effect, and the shared exception state
    /// must be unlocked.
    pub(super) fn refuse_resume(&mut self, request: &ResumeRequest, refusal: BackendError) -> BackendResult<()>
    {
        if refusal == BackendError::StopPending
            && let Some(event) = self.try_next_event()
        {
            if event.as_ref().is_ok_and(|event| self.is_stray_step(event)) {
                tracing::debug!(pid = %self.pid, "dropping a stray single-step exception before a resume");
                return Backend::resume(self, request);
            }
            self.peeked.push_front(event);
        }
        Err(refusal)
    }

    /// Start the last resume's request again after a stray step was delivered, without
    /// its signals (that resume delivered them), `pause` after its exception.
    /// Returns whether the target runs again, or a stop that came meanwhile is queued for
    /// `wait`; on any other failure the stray step is reported as it is.
    ///
    /// Resumed at once, a thread whose CPU kept the step bit loaded took the same exception
    /// again, often several times in a row; after a pause of a millisecond it ran on every
    /// time (#1009), so the pause starts there and doubles with each repeat.
    pub(super) fn resume_past_stray_step(&mut self, pause: Duration) -> bool
    {
        let Some(mut request) = self.last_resume.clone() else {
            return false;
        };
        request.signals.clear();
        request.raised.clear();
        tracing::debug!(pid = %self.pid, ?pause, "resuming past a stray single-step exception");
        thread::sleep(pause);
        match Backend::resume(self, &request) {
            Ok(()) => true,
            Err(BackendError::StopPending) => {
                self.ensure_stop_queued();
                true
            }
            Err(error) => {
                tracing::warn!("could not resume past a stray single-step exception: {error}");
                false
            }
        }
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
    /// Every action is supported. A signal must name a thread that does not stay suspended
    /// and, in `signals`, one holding a soft-signal exception (`Unsupported` otherwise). A
    /// thread named in `thread_actions` or `raised` must exist (`NotFound` otherwise).
    pub(super) fn check_resume_request(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        let held = request.signals.iter().map(|entry| (entry, true));
        let raised = request.raised.iter().map(|entry| (entry, false));
        for ((thread, signal), needs_hold) in held.chain(raised) {
            if request.action_for(*thread) == ThreadAction::Suspend {
                return Err(BackendError::Unsupported(format!(
                    "a signal cannot be passed to thread {} while it stays suspended",
                    thread.raw()
                )));
            }
            if !needs_hold {
                self.thread_port(*thread)?;
            } else if !lock_shared(&self.exception_state)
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
    /// What a planted trap replaces is noted first, for children forked with it (#1392).
    ///
    /// The shared state stays locked from the plan to the commit, so the exception loop
    /// cannot arm, disarm or rewrite a birth site in between.
    pub(super) fn write_engine_memory(&mut self, address: Address, data: &[u8]) -> Result<()>
    {
        let shared = Arc::clone(&self.exception_state);
        let mut state = lock_shared(&shared);
        state.planted.note_write(self.task, address.value(), data);
        let Some(write) = state.birth.plan_engine_write(address.value(), data) else {
            drop(state);
            return self.write_target_memory(address, data);
        };
        self.write_target_memory(address, &write.bytes)?;
        state.birth.commit_engine_write(write);
        Ok(())
    }
}
