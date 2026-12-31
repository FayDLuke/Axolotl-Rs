//! Synchronous block vetoes run after validation, before drops, durability
//! changes, hunger or terrain updates. The caller holds the player lock.
use super::{forms, inventory::Item, Game, Pos, Slot};
use axolotl_sdk::{Action, Block, Event};

impl Game {
    pub(super) fn allow_block(&self, slot: &Slot, pos: Pos, id: i32, placing: bool) -> bool {
        if self.listeners.is_empty() {
            return true;
        }
        let block = Block {
            position: pos,
            runtime_id: id,
            name: Item::by_block(id).map(|(_, name)| format!("minecraft:{name}")),
        };
        let event = if placing {
            Event::BlockPlace {
                block,
                cancelled: false,
            }
        } else {
            Event::BlockBreak {
                block,
                cancelled: false,
            }
        };
        let mut context = forms::event(&slot.player, slot.actor, event);
        for (owner, listener) in self.listeners.iter().enumerate() {
            let actions = listener.call(&context);
            for action in actions {
                match action {
                    Action::SetCancelled(value) => {
                        if let Event::BlockPlace { cancelled, .. }
                        | Event::BlockBreak { cancelled, .. } = &mut context.event
                        {
                            *cancelled = value;
                        }
                    }
                    Action::Message(_) | Action::CloseForms | Action::SendForm { .. } => {
                        // A predicted break may finish on a later server tick.
                        // Defer feedback to the session that owns the form IDs.
                        let mut inbox = slot.inbox.lock().unwrap();
                        if inbox.feedback.len() < 64 {
                            inbox.feedback.push_back((owner, action));
                        }
                    }
                    _ => {}
                }
            }
        }
        !context.event.cancelled()
    }
}
