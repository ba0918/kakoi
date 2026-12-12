use std::{io, os::unix::net::UnixStream};

use super::protocol::InitReply;
use super::{close_network, drain_network, poll, prepare_failure, strongest_reason, ChildGuard};
use crate::preparation::record;
use crate::running::{Control, ResultUpdate};
use crate::{
    ipc, DiagnosticRecord, ExitReason, MainOutcome, NetworkCleanup, PrepareError, ProcessCleanup,
    RunEventKind, RunOutcome, RunStatus,
};
use kakoi_net::session::{Session, SessionState};

pub(super) struct Supervisor<'a> {
    pub(super) child: &'a mut ChildGuard,
    pub(super) init: &'a UnixStream,
    pub(super) network: &'a mut Option<Session>,
    pub(super) events: &'a mut crate::events::Sender,
}

struct Shutdown {
    reason: ExitReason,
    // None while running. Even a run without a network can be stopping.
    cleanup: Option<NetworkCleanup>,
    diagnostics: Vec<DiagnosticRecord>,
}

impl Supervisor<'_> {
    pub(super) fn run(
        mut self,
        owner: &UnixStream,
        control: &UnixStream,
        result: &UnixStream,
    ) -> Result<(), PrepareError> {
        let mut shutdown = Shutdown {
            reason: ExitReason::Completed,
            cleanup: None,
            diagnostics: Vec::new(),
        };
        let mut owner_lost = false;
        let mut control_lost = false;
        let mut main = MainOutcome::Unknown;
        let outcome = loop {
            self.events.flush();
            if kakoi_linux::supervisor_signals::take_shutdown_requested()
                && shutdown.cleanup.is_none()
            {
                self.request_stop(&mut shutdown, ExitReason::StopRequested);
            }
            self.poll_network(&mut shutdown);
            let init_ready = poll(self.init, 20).map_err(prepare_failure)?;
            if !owner_lost && poll(owner, 0).map_err(prepare_failure)? {
                owner_lost = true;
                self.request_stop(&mut shutdown, ExitReason::OwnerLost);
            }
            if !control_lost && poll(control, 0).map_err(prepare_failure)? {
                let observed = match ipc::recv::<Control>(control) {
                    Ok((Control::Stop, fds)) if fds.is_empty() => ExitReason::StopRequested,
                    _ => {
                        control_lost = true;
                        ExitReason::InfrastructureFailure
                    }
                };
                self.request_stop(&mut shutdown, observed);
            }
            if !init_ready {
                continue;
            }
            match ipc::recv::<InitReply>(self.init) {
                Ok((InitReply::Main(observed), fds)) if fds.is_empty() => {
                    main = observed;
                    self.retain_main(result, main, &mut shutdown)?;
                }
                Ok((InitReply::Finished(mut outcome), fds)) if fds.is_empty() => {
                    outcome.reason = strongest_reason(shutdown.reason, outcome.reason);
                    break outcome;
                }
                _ => {
                    break RunOutcome {
                        main,
                        reason: ExitReason::InfrastructureFailure,
                        network: NetworkCleanup::NotApplicable,
                        processes: ProcessCleanup::Unconfirmed,
                        diagnostics: vec![DiagnosticRecord {
                            detail: "init result connection lost".into(),
                            os_error: None,
                        }],
                    }
                }
            }
        };
        self.finish(result, outcome, shutdown)
    }

    fn request_stop(&mut self, shutdown: &mut Shutdown, observed: ExitReason) {
        shutdown.reason = strongest_reason(shutdown.reason, observed);
        if shutdown.cleanup.is_some() {
            return;
        }
        self.events.emit(RunEventKind::Status(RunStatus::Stopping));
        let cleanup = close_network(self.network, &mut shutdown.diagnostics);
        shutdown.cleanup = Some(cleanup);
        if cleanup == NetworkCleanup::Unconfirmed {
            let _ = self.child.0.kill();
        } else {
            let _ = ipc::send(self.init, &Control::Stop, &[]);
        }
    }

    fn poll_network(&mut self, shutdown: &mut Shutdown) {
        let Some(session) = self.network.as_mut() else {
            return;
        };
        let unsafe_failure = if shutdown.cleanup.is_none() {
            session
                .poll()
                .err()
                .filter(|_| session.state() == SessionState::Unsafe)
        } else {
            None
        };
        if let Some(cause) = unsafe_failure {
            shutdown.diagnostics.push(record(&cause));
            shutdown.reason = ExitReason::InfrastructureFailure;
            self.events.emit(RunEventKind::Status(RunStatus::Stopping));
            shutdown.cleanup = Some(close_network(self.network, &mut shutdown.diagnostics));
            let _ = self.child.0.kill();
        }
        if let Some(session) = self.network.as_mut() {
            while let Some((notification, missed)) = session.take_state_notification() {
                self.events.next = self.events.next.saturating_add(missed);
                self.events.emit(network_event(notification));
            }
        }
    }

    fn retain_main(
        &mut self,
        result: &UnixStream,
        main: MainOutcome,
        shutdown: &mut Shutdown,
    ) -> Result<(), PrepareError> {
        self.events.emit(RunEventKind::Status(RunStatus::Stopping));
        // Keep the observed main independently before a network close can block
        // or fail; init still waits for release.
        let retained = ipc::send(result, &ResultUpdate::Main(main), &[])
            .and_then(|()| ipc::recv::<()>(result));
        let cleanup = close_network(self.network, &mut shutdown.diagnostics);
        shutdown.cleanup = Some(cleanup);
        let (_, fds) = retained.map_err(prepare_failure)?;
        if !fds.is_empty() {
            return Err(prepare_failure(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected result acknowledgement descriptors",
            )));
        }
        if cleanup == NetworkCleanup::Unconfirmed {
            let _ = self.child.0.kill();
        } else {
            ipc::send(self.init, &Control::MainRetained, &[]).map_err(prepare_failure)?;
        }
        Ok(())
    }

    fn finish(
        self,
        result: &UnixStream,
        mut outcome: RunOutcome,
        mut shutdown: Shutdown,
    ) -> Result<(), PrepareError> {
        let waited = self.child.0.wait().map_err(prepare_failure)?;
        outcome.network = shutdown.cleanup.unwrap_or(NetworkCleanup::NotApplicable);
        if self.network.is_some() {
            if outcome.network == NetworkCleanup::NotApplicable {
                outcome.network = close_network(self.network, &mut shutdown.diagnostics);
            }
            if !drain_network(self.network, &mut shutdown.diagnostics) {
                outcome.processes = ProcessCleanup::Unconfirmed;
            }
        }
        if !shutdown.diagnostics.is_empty() {
            outcome.reason = ExitReason::InfrastructureFailure;
            outcome.diagnostics.extend(shutdown.diagnostics);
        }
        if !waited.success() {
            outcome.processes = ProcessCleanup::Unconfirmed;
            outcome.reason = ExitReason::InfrastructureFailure;
        }
        self.events.emit(RunEventKind::Status(RunStatus::Finished));
        ipc::send(
            result,
            &ResultUpdate::Finished(outcome, self.events.next),
            &[],
        )
        .map_err(prepare_failure)
    }
}

fn network_event(notification: kakoi_net::notification::Notification) -> RunEventKind {
    use kakoi_net::notification::NetworkState;
    RunEventKind::Network {
        state: notification.state.map(|state| match state {
            NetworkState::Running => crate::NetworkEventState::Running,
            NetworkState::Isolated => crate::NetworkEventState::Isolated,
            NetworkState::Unsafe => crate::NetworkEventState::Unsafe,
        }),
        detail: notification.detail.to_string(),
        truncated: false,
    }
}
