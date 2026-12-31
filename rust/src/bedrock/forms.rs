//! Player::sendForm and InGamePacketHandler::handleModalFormResponse.
//! Pending forms belong to a single connection. Listener indices stay stable
//! for the lifetime of the game, including when a PHAR worker stops.
use super::{
    chat,
    wire::{Packet, Reader},
    Game, Player,
};
use anyhow::{ensure, Context, Result};
use axolotl_sdk::{Action, Event, PlayerEvent, Value};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Forms {
    next: u32,
    pending: HashMap<u32, (usize, String)>,
}

pub(super) fn event(player: &Player, actor: u32, event: Event) -> PlayerEvent {
    PlayerEvent {
        name: player.name.clone(),
        uuid: player.uuid.to_string(),
        actor,
        event,
    }
}

fn message(event: Event) -> Option<String> {
    match event {
        Event::Chat {
            message,
            cancelled: false,
        } => Some(message),
        _ => None,
    }
}

impl Forms {
    pub(super) fn dispatch(
        &mut self,
        game: &Game,
        player: &Player,
        actor: u32,
        input: Event,
        out: &mut Vec<Packet>,
    ) -> Option<String> {
        if game.listeners.is_empty() {
            return message(input);
        }
        let mut context = event(player, actor, input);
        for (owner, listen) in game.listeners.iter().enumerate() {
            let actions = listen.call(&context);
            if !matches!(context.event, Event::Quit) {
                self.apply(owner, actions, &mut context.event, out);
            }
        }
        message(context.event)
    }

    fn apply(
        &mut self,
        owner: usize,
        actions: Vec<Action>,
        event: &mut Event,
        out: &mut Vec<Packet>,
    ) {
        for action in actions {
            match action {
                Action::CancelChat | Action::SetCancelled(_) => {
                    if let Event::Chat { cancelled, .. } = event {
                        *cancelled = !matches!(action, Action::SetCancelled(false));
                    }
                }
                Action::SetChat(line) => {
                    if let Event::Chat { message, .. } = event {
                        *message = line;
                    }
                }
                other => self.feedback(owner, other, out),
            }
        }
    }

    pub(super) fn feedback(&mut self, owner: usize, action: Action, out: &mut Vec<Packet>) {
        match action {
            Action::Message(text) => out.push(chat::raw(&text)),
            Action::CloseForms => out.push(Packet::new(0x136)),
            Action::SendForm { tag, form } => {
                if !form.is_object() || self.pending.len() >= 64 {
                    return;
                }
                let Some(next) = self.next.checked_add(1) else {
                    return;
                };
                let mut packet = Packet::new(0x64);
                packet.uint(self.next);
                packet.string(&form.to_string());
                self.pending.insert(self.next, (owner, tag));
                self.next = next;
                out.push(packet);
            }

            _ => {}
        }
    }

    pub(super) fn response(
        &mut self,
        game: &Game,
        player: &Player,
        actor: u32,
        r: &mut Reader<'_>,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        let id = r.uint()?;
        let data = if r.flag()? { Some(r.bytes()?) } else { None };
        let cancelled = r.flag()?;
        if cancelled {
            r.byte()?;
        }
        r.end()?;
        ensure!(cancelled || data.is_some(), "missing form response");
        let bytes = data.unwrap_or_default();
        ensure!(
            cancelled || bytes.len() <= 10 * 1024,
            "form response too large"
        );
        if !self.pending.contains_key(&id) {
            return Ok(());
        }
        let value = if cancelled {
            Value::Null
        } else {
            let value: Value = serde_json::from_slice(bytes).context("invalid form response")?;
            // Upstream JSON depth 2 permits scalar fields but no nested containers.
            let scalar = |v: &Value| !v.is_array() && !v.is_object();
            ensure!(
                match &value {
                    Value::Array(v) => v.iter().all(scalar),
                    Value::Object(v) => v.values().all(scalar),
                    _ => true,
                },
                "nested form response"
            );
            value
        };
        let (owner, tag) = self.pending.remove(&id).unwrap();
        let mut context = event(player, actor, Event::FormResponse { tag, data: value });
        let actions = game.listeners[owner].call(&context);
        self.apply(owner, actions, &mut context.event, out);
        Ok(())
    }
}
