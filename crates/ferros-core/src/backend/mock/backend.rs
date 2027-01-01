use std::sync::Arc;
use std::time::{Duration, Instant};

use super::memory::{read_bytes, write_bytes};
use super::script::Race;
use super::{MockBackend, MockCall, MockState, invalid_state, unknown_thread};
use crate::arch::{Arch, Arm64};
use crate::backend::{
    Backend, BackendError, BackendResult, DetachMode, HardwareWatchpoint, LaunchSpec, LoadedImage, ResumeRequest, StopEvent,
    ThreadAction,
};
use crate::types::{Address, Architecture, MemoryRegion, MemoryRegionId, ProcessId, Registers, ThreadId};

impl Backend for MockBackend
{
    fn launch(&mut self, spec: &LaunchSpec) -> BackendResult<ProcessId>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::Launch(spec.clone()))?;
        if inner.state != MockState::NoProcess {
            return Err(invalid_state("launch: a process is already being debugged"));
        }
        inner.state = MockState::Stopped;
        Ok(inner.pid)
    }

    fn attach(&mut self, pid: ProcessId) -> BackendResult<()>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::Attach(pid))?;
        if inner.state != MockState::NoProcess {
            return Err(invalid_state("attach: a process is already being debugged"));
        }
        inner.pid = pid;
        inner.state = MockState::Stopped;
        Ok(())
    }

    /// Both modes end the in-memory process the same way; the mode is recorded in
    /// [`MockCall::Detach`] for tests to check.
    fn detach(&mut self, mode: DetachMode) -> BackendResult<()>
    {
        let mut inner = self.lock();
        if let Err(err) = inner.begin(MockCall::Detach(mode)) {
            if matches!(err, BackendError::DetachCleanup(_)) && inner.state == MockState::Stopped {
                inner.end_process();
            }
            return Err(err);
        }
        inner.require_stopped("detach")?;
        inner.end_process();
        Ok(())
    }

    fn hold_attached_on_drop(&mut self)
    {
        let mut inner = self.lock();
        inner.calls.push(MockCall::HoldAttachedOnDrop);
        if inner.state != MockState::NoProcess {
            inner.state = MockState::Stopped;
        }
    }

    fn kill(&mut self) -> BackendResult<()>
    {
        let mut inner = self.lock();
        if let Err(err) = inner.begin(MockCall::Kill) {
            if matches!(err, BackendError::KillCleanup(_)) && inner.state != MockState::NoProcess {
                inner.end_process();
            }
            return Err(err);
        }
        inner.require_process("kill")?;
        inner.end_process();
        Ok(())
    }

    /// Never sleeps: with nothing to report, a finite timeout returns `Ok(None)` at once.
    fn wait(&mut self, timeout: Option<Duration>) -> BackendResult<Option<StopEvent>>
    {
        // Run without the lock: the hook may use the mock.
        let hook = self.lock().before_wait.take();
        if let Some(hook) = hook {
            hook.0();
        }
        let mut inner = self.lock();
        inner.begin(MockCall::Wait(timeout))?;
        if let Some((event, due)) = inner.dying.take() {
            let delivered = inner.wait_for_death(event.clone(), due, timeout);
            if delivered.is_none() {
                inner.dying = Some((event, due));
            }
            return Ok(delivered);
        }
        match inner.state {
            MockState::NoProcess => Err(invalid_state("wait: no process")),
            MockState::Stopped => match inner.pending.pop_front() {
                Some(event) => Ok(Some(inner.deliver(event))),
                None if timeout.is_some() => Ok(None),
                None => Err(invalid_state(
                    "wait(None): the target is stopped with nothing pending and would block forever",
                )),
            },
            MockState::Running => {
                // Leave the script queued for this many waits, so a test can send a
                // request before the stop is delivered.
                if inner.holds > 0 {
                    inner.holds -= 1;
                    return match timeout {
                        Some(_) => Ok(None),
                        None => Err(invalid_state(
                            "wait(None): scripted stops are held; a real backend would block",
                        )),
                    };
                }
                // A scripted stop held for an interrupt stays queued through ordinary
                // waits, then wins over `Interrupted` on the interrupt's wait.
                let held = inner.script_beats_interrupt;
                let interrupt_pending = inner.interrupt_requested || inner.queued_interrupts > 0;
                if held && !interrupt_pending {
                    return match timeout {
                        Some(_) => Ok(None),
                        None => Err(invalid_state(
                            "wait(None): a scripted stop is held for an interrupt; a real backend would block",
                        )),
                    };
                }
                let beats = held && inner.script.front().is_some();
                if interrupt_pending && !beats {
                    inner.take_interrupt();
                    return Ok(Some(inner.deliver(StopEvent::Interrupted { thread: None })));
                }
                if interrupt_pending {
                    inner.take_interrupt();
                }
                let Some(stops) = inner.script.front().cloned() else {
                    return match timeout {
                        Some(_) => Ok(None),
                        None => Err(invalid_state(
                            "wait(None): the mock script is exhausted; a real backend would block forever",
                        )),
                    };
                };
                inner.apply_effects(&stops)?;
                inner.script.pop_front();
                let mut events = stops.into_iter().map(|stop| stop.event);
                let first = events.next().unwrap_or(StopEvent::Interrupted { thread: None });
                inner.pending.extend(events);
                Ok(Some(inner.deliver(first)))
            }
        }
    }

    fn resume(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::Resume(request.clone()))?;
        inner.require_stopped("resume")?;
        if inner.dying.is_some() {
            return Err(invalid_state("resume: process death is pending; drain it with wait"));
        }
        if let Some((nth, race)) = inner.racing.front().cloned() {
            if nth == 1 {
                inner.racing.pop_front();
                match race {
                    Race::Stops(stops) => {
                        inner.apply_effects(&stops)?;
                        inner.pending.extend(stops.into_iter().map(|stop| stop.event));
                    }
                    Race::Death(event, delay) => {
                        inner.dying = Some((event, Instant::now() + delay));
                        return Err(BackendError::StopPending);
                    }
                }
            } else if let Some(race) = inner.racing.front_mut() {
                race.0 -= 1;
            }
        }
        if !inner.pending.is_empty() {
            return Err(BackendError::StopPending);
        }
        if let Some((thread, _)) = request
            .thread_actions
            .iter()
            .find(|(thread, _)| !inner.threads.contains_key(&thread.raw()))
        {
            return Err(unknown_thread(*thread));
        }
        for (thread, signal) in request.signals.iter().chain(&request.raised) {
            if !inner.threads.contains_key(&thread.raw()) {
                return Err(unknown_thread(*thread));
            }
            if request.action_for(*thread) == ThreadAction::Suspend {
                return Err(BackendError::Unsupported(format!(
                    "resume: signal {signal} is named for thread {}, which stays suspended",
                    thread.raw()
                )));
            }
        }
        if let Some(stops) = inner.script.front() {
            for expected in stops.iter().filter_map(|stop| stop.expected_resume.as_ref()) {
                if expected != request {
                    return Err(invalid_state(format!(
                        "resume: the mock script expected {expected:?} but the engine asked for {request:?}"
                    )));
                }
            }
        }
        inner.state = MockState::Running;
        Ok(())
    }

    fn interrupt(&mut self) -> BackendResult<()>
    {
        let hook = self.lock().before_interrupt.take();
        if let Some(hook) = hook {
            hook.0();
        }
        let mut inner = self.lock();
        inner.begin(MockCall::Interrupt)?;
        match inner.state {
            MockState::NoProcess => Err(invalid_state("interrupt: no process")),
            MockState::Stopped => Ok(()),
            MockState::Running => {
                if inner.drop_interrupts {
                    return Ok(());
                }
                if inner.queue_each_interrupt {
                    inner.queued_interrupts += 1;
                } else {
                    inner.interrupt_requested = true;
                }
                Ok(())
            }
        }
    }

    fn threads(&mut self) -> BackendResult<Vec<ThreadId>>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::Threads)?;
        inner.require_stopped("threads")?;
        Ok(inner.threads.keys().copied().map(ThreadId::new).collect())
    }

    fn thread_name(&mut self, thread: ThreadId) -> BackendResult<Option<String>>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::ThreadName(thread))?;
        inner.require_stopped("thread_name")?;
        if !inner.threads.contains_key(&thread.raw()) {
            return Err(unknown_thread(thread));
        }
        Ok(inner.thread_names.get(&thread.raw()).cloned())
    }

    fn pending_stops(&mut self) -> BackendResult<Vec<StopEvent>>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::PendingStops)?;
        inner.require_stopped("pending_stops")?;
        Ok(inner.pending.iter().filter(|event| !event.is_terminal()).cloned().collect())
    }

    fn read_registers(&mut self, thread: ThreadId) -> BackendResult<Registers>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::ReadRegisters(thread))?;
        inner.require_stopped("read_registers")?;
        inner
            .threads
            .get(&thread.raw())
            .cloned()
            .ok_or_else(|| unknown_thread(thread))
    }

    fn write_registers(&mut self, thread: ThreadId, registers: &Registers) -> BackendResult<()>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::WriteRegisters {
            thread,
            registers: registers.clone().into(),
        })?;
        inner.require_stopped("write_registers")?;
        if registers.architecture() != inner.architecture {
            return Err(BackendError::Unsupported(format!(
                "write_registers: registers are for {:?}, the target is {:?}",
                registers.architecture(),
                inner.architecture
            )));
        }
        let is_arm64 = inner.architecture == Architecture::Arm64;
        let slot = inner.threads.get_mut(&thread.raw()).ok_or_else(|| unknown_thread(thread))?;
        *slot = registers.clone();
        // The contract says the named field wins where arm64 holds x29 twice.
        if is_arm64 && let Some(x29) = slot.general.get_mut(29) {
            *x29 = slot.fp.value();
        }
        Ok(())
    }

    fn read_memory(&mut self, address: Address, len: usize) -> BackendResult<Vec<u8>>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::ReadMemory { address, len })?;
        inner.require_stopped("read_memory")?;
        read_bytes(&inner.memory, address, len)
    }

    /// Succeeds on mapped regions whatever their permissions, as the contract requires.
    fn write_memory(&mut self, address: Address, data: &[u8]) -> BackendResult<()>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::WriteMemory {
            address,
            data: data.to_vec(),
        })?;
        inner.require_stopped("write_memory")?;
        if inner.dying.is_some() {
            return Err(BackendError::NotFound(format!("process {} has exited", inner.pid)));
        }
        write_bytes(&mut inner.memory, address, data)
    }

    fn memory_regions(&mut self) -> BackendResult<Vec<MemoryRegion>>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::MemoryRegions)?;
        inner.require_stopped("memory_regions")?;
        Ok(inner
            .memory
            .iter()
            .enumerate()
            .map(|(index, (&start, region))| {
                MemoryRegion::new(
                    MemoryRegionId::new(index),
                    Address::new(start),
                    Address::new(start + region.bytes.len() as u64),
                    region.permissions,
                    None,
                )
            })
            .collect())
    }

    fn images(&mut self) -> BackendResult<Vec<LoadedImage>>
    {
        let mut inner = self.lock();
        inner.begin(MockCall::Images)?;
        inner.require_stopped("images")?;
        Ok(inner.images.clone())
    }

    fn image_load_notifier(&mut self) -> BackendResult<Option<crate::backend::ImageLoadNotifier>>
    {
        let inner = self.lock();
        inner.require_stopped("image_load_notifier")?;
        Ok(inner.image_load_notifier)
    }

    fn watchpoint_slots(&mut self) -> BackendResult<usize>
    {
        self.lock().debug_slots("watchpoint_slots", 0)
    }

    fn set_watchpoints(&mut self, watchpoints: &[HardwareWatchpoint]) -> BackendResult<()>
    {
        self.lock().debug_slots("set_watchpoints", watchpoints.len()).map(|_| ())
    }

    fn hardware_breakpoint_slots(&mut self) -> BackendResult<usize>
    {
        self.lock().debug_slots("hardware_breakpoint_slots", 0)
    }

    fn set_hardware_breakpoints(&mut self, addresses: &[Address]) -> BackendResult<()>
    {
        self.lock()
            .debug_slots("set_hardware_breakpoints", addresses.len())
            .map(|_| ())
    }

    fn architecture(&self) -> Architecture
    {
        self.lock().architecture
    }

    fn arch(&self) -> BackendResult<Arc<dyn Arch>>
    {
        let inner = self.lock();
        match (&inner.arch, inner.architecture) {
            (Some(configured), _) => Ok(Arc::clone(configured)),
            (None, Architecture::Arm64) => Ok(Arc::new(Arm64::new())),
            (None, other) => Err(BackendError::Unsupported(format!("the mock has no arch for {other}"))),
        }
    }
}
