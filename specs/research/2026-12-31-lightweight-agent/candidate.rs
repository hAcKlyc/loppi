// Offline design exercise. No connection to Loppi, the cloud or any persistent store.
// One call to step() handles one already-authorized, decoded model response.
// Production must also reserve charges before sending and recheck state in the commit transaction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Edit {
    id: u32,
    revision: u32,
    event: u32,
    from: &'static str,
    to: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Skip,
    Lookup,       // Restricted to the current candidate. No arbitrary query string.
    Propose(u32), // Reference only. The model cannot invent the replacement.
}
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Stop,
    Resume(Edit),  // Persist this reference, then release the worker.
    Pending(Edit), // A reviewable proposal, never a vocabulary write.
}

struct Ticket {
    event: u32,
    version: u32,
    term: &'static str,
    shown: Option<Edit>,
    turn: u8,
}

// active is the complete, scoped view of relevant manual corrections from the host.
// An implementation with truncated search results must check conflicts separately.
struct Snapshot<'a> {
    version: u32,
    allowed: bool,
    remaining_after_send: u8,
    active: &'a [Edit],
}

fn step(ticket: Ticket, now: Snapshot<'_>, action: Action) -> Outcome {
    if !now.allowed || now.version != ticket.version || !(1..=2).contains(&ticket.turn) {
        return Outcome::Stop;
    }
    let mut matches = now.active.iter().filter(|e| {
        e.event != ticket.event && e.from == ticket.term && !e.to.is_empty() && e.to != e.from
    });
    let Some(first) = matches.next() else { return Outcome::Stop };
    if matches.any(|e| e.to != first.to) {
        return Outcome::Stop;
    }
    match action {
        Action::Lookup if ticket.turn == 1 && now.remaining_after_send > 0 && ticket.shown.is_none() => {
            Outcome::Resume(*first)
        }
        Action::Propose(id) => match ticket.shown {
            Some(e)
                if id == e.id
                    && e.from == ticket.term
                    && e.event != ticket.event
                    && e.to == first.to
                    && now.active.contains(&e) =>
            {
                Outcome::Pending(e)
            }
            _ => Outcome::Stop,
        },
        _ => Outcome::Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Outcome::*;
    const E: Edit = Edit { id: 7, revision: 1, event: 1, from: "洛皮", to: "Loppi" };
    fn first() -> Ticket {
        Ticket { event: 2, version: 8, term: "洛皮", shown: None, turn: 1 }
    }
    fn next() -> Ticket {
        Ticket { shown: Some(E), turn: 2, ..first() }
    }
    fn live() -> Snapshot<'static> {
        Snapshot { version: 8, allowed: true, remaining_after_send: 1, active: &[E] }
    }
    #[test]
    fn lookup_and_resume() {
        let Resume(e) = step(first(), live(), Lookup) else { panic!() };
        assert_eq!(step(Ticket { shown: Some(e), ..next() }, live(), Propose(e.id)), Pending(E));
    }
    #[test]
    fn can_finish_in_one_turn() {
        assert_eq!(step(first(), live(), Skip), Stop);
        assert_eq!(step(Ticket { shown: Some(E), ..first() }, live(), Propose(7)), Pending(E));
    }
    #[test]
    fn no_repeat_or_third_turn() {
        assert_eq!(step(next(), live(), Lookup), Stop);
        assert_eq!(step(Ticket { turn: 3, ..next() }, live(), Propose(7)), Stop);
        assert_eq!(step(first(), Snapshot { remaining_after_send: 0, ..live() }, Lookup), Stop);
    }
    #[test]
    fn no_unseen_or_fabricated_evidence() {
        assert_eq!(step(first(), live(), Propose(7)), Stop);
        assert_eq!(step(next(), live(), Propose(999)), Stop);
        assert_eq!(step(Ticket { event: 1, ..first() }, live(), Lookup), Stop);
    }
    #[test]
    fn revoked_or_changed_evidence() {
        assert_eq!(step(next(), Snapshot { active: &[], ..live() }, Propose(7)), Stop);
        let revised = [Edit { revision: 2, ..E }];
        assert_eq!(step(next(), Snapshot { active: &revised, ..live() }, Propose(7)), Stop);
    }
    #[test]
    fn conflicting_spellings() {
        let both = [E, Edit { id: 9, event: 3, to: "Loppy", ..E }];
        assert_eq!(step(next(), Snapshot { active: &both, ..live() }, Propose(7)), Stop);
    }
    #[test]
    fn stale_event_or_disabled() {
        assert_eq!(step(next(), Snapshot { version: 9, ..live() }, Propose(7)), Stop);
        assert_eq!(step(next(), Snapshot { allowed: false, ..live() }, Propose(7)), Stop);
    }
}
