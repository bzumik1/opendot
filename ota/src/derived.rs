use bootctl::control::{Attempt, Outcome};
use bootctl::identity::BuildIdentity;

use crate::journal::{Done, Job};

#[derive(Clone, Copy, Debug)]
pub struct Trials<'a> {
    pub count: usize,
    pub latest: Option<&'a Attempt>,
}

impl<'a> Trials<'a> {
    pub fn tally(attempts: impl Iterator<Item = &'a Attempt>) -> Self {
        attempts.fold(
            Trials {
                count: 0,
                latest: None,
            },
            |trials, attempt| Trials {
                count: trials.count + 1,
                latest: Some(attempt),
            },
        )
    }

    pub fn reverted(&self, last_update: Option<&Done>, open: Option<&Job>) -> bool {
        let succeeded = last_update.is_some_and(|done| done.error.is_none());
        let open_owns_latest = open.is_some_and(|job| self.count > job.attempts_before);
        succeeded
            && !open_owns_latest
            && self
                .latest
                .is_some_and(|attempt| attempt.outcome == Outcome::Failed)
    }
}

pub fn rollback_target<'a>(
    previous: Option<&'a str>,
    running: Option<&BuildIdentity>,
    identity_of: impl FnOnce(&str) -> Option<BuildIdentity>,
) -> Option<&'a str> {
    let previous = previous?;
    match running {
        Some(running) if identity_of(previous) == Some(*running) => None,
        _ => Some(previous),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Op;
    use bootctl::control::Order;
    use bootctl::identity::SystemId;
    use bootctl::slot::Slot;

    fn identity(n: u8) -> BuildIdentity {
        BuildIdentity {
            fit_sha256: [n; 32],
            system: SystemId {
                bytes: 4096,
                sha256: [n; 32],
            },
        }
    }

    fn attempts(outcomes: &[Outcome]) -> Vec<Attempt> {
        outcomes
            .iter()
            .zip(1u8..)
            .map(|(outcome, n)| Attempt {
                order: Order {
                    device: [1; 32],
                    from_boot: [2; 16],
                    slot: Slot::A,
                    seq: u32::from(n),
                    build: identity(n),
                },
                outcome: *outcome,
                reported_refusal: None,
            })
            .collect()
    }

    fn update(error: Option<&str>) -> Done {
        Done {
            device: "one".to_owned(),
            request: format!("{:032x}", 1),
            op: Op::Install,
            version: "1.1".to_owned(),
            error: error.map(str::to_owned),
        }
    }

    fn job(attempts_before: usize) -> Job {
        Job {
            device: "one".to_owned(),
            key: [1; 32],
            request: format!("{:032x}", 2),
            op: Op::Install,
            version: "1.2".to_owned(),
            build: identity(2),
            attempts_before,
            from: Some(("1.1".to_owned(), identity(1))),
            sent: true,
        }
    }

    fn reverted(outcomes: &[Outcome], last: Option<Done>, open: Option<Job>) -> bool {
        let ledger = attempts(outcomes);
        Trials::tally(ledger.iter()).reverted(last.as_ref(), open.as_ref())
    }

    #[test]
    fn tally_counts_every_attempt_and_keeps_the_newest() {
        let none = attempts(&[]);
        let empty = Trials::tally(none.iter());
        assert_eq!((empty.count, empty.latest), (0, None));
        let ledger = attempts(&[Outcome::Committed, Outcome::Failed, Outcome::Started]);
        let trials = Trials::tally(ledger.iter());
        assert_eq!(trials.count, 3);
        assert_eq!(trials.latest, ledger.last());
    }

    #[test]
    fn a_committed_update_that_fell_back_is_reverted() {
        let fell_back = [Outcome::Committed, Outcome::Failed];
        let ok = || Some(update(None));
        assert!(reverted(&fell_back, ok(), None));
        assert!(reverted(&fell_back, ok(), Some(job(2))));
        assert!(reverted(&[Outcome::Failed], ok(), Some(job(1))));
    }

    #[test]
    fn a_newer_open_job_that_owns_the_failed_attempt_is_not_a_fallback() {
        let ok = || Some(update(None));
        let abandoned = [Outcome::Committed, Outcome::Failed];
        assert!(!reverted(&abandoned, ok(), Some(job(1))));
        let both = [Outcome::Failed, Outcome::Failed];
        assert!(!reverted(&both, ok(), Some(job(1))));
        assert!(reverted(&both, ok(), Some(job(2))));
    }

    #[test]
    fn only_a_failed_latest_attempt_after_a_successful_update_counts() {
        let ok = || Some(update(None));
        for latest in [
            Outcome::Started,
            Outcome::Committed,
            Outcome::NotStarted,
            Outcome::RetryAllowed,
        ] {
            assert!(
                !reverted(&[Outcome::Failed, latest], ok(), None),
                "{latest:?}"
            );
        }
        assert!(!reverted(&[], ok(), None));
        assert!(!reverted(&[Outcome::Failed], None, None));
        let failed = Some(update(Some("trial_failed")));
        assert!(!reverted(&[Outcome::Failed], failed, None));
    }

    #[test]
    fn a_rollback_is_not_offered_to_the_build_that_runs() {
        let lookup = |version: &str| match version {
            "1.0" => Some(identity(1)),
            "1.1" | "1.1-lts" => Some(identity(2)),
            _ => None,
        };
        let running = identity(2);
        let offered = |previous, running| rollback_target(previous, running, lookup);
        assert_eq!(offered(Some("1.0"), Some(&running)), Some("1.0"));
        assert_eq!(offered(Some("1.1"), Some(&running)), None);
        assert_eq!(offered(Some("1.1-lts"), Some(&running)), None);
        assert_eq!(offered(None, Some(&running)), None);
    }

    #[test]
    fn without_a_matching_observation_the_journal_offer_stands() {
        let lookup = |version: &str| match version {
            "1.1" => Some(identity(2)),
            _ => None,
        };
        let offered =
            |previous, running: Option<&BuildIdentity>| rollback_target(previous, running, lookup);
        assert_eq!(offered(Some("1.1"), None), Some("1.1"));
        assert_eq!(offered(Some("9.9"), Some(&identity(2))), Some("9.9"));
        let other_system = BuildIdentity {
            system: SystemId {
                bytes: 4096,
                sha256: [3; 32],
            },
            ..identity(2)
        };
        assert_eq!(offered(Some("1.1"), Some(&other_system)), Some("1.1"));
    }
}
