//! Protocol IDs come from BedrockData. Stack sizes follow PowerNukkitX definitions.
use super::{Item, CATALOG};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{collections::HashMap, sync::LazyLock};

struct Vanilla {
    names: HashMap<&'static str, Item>,
    ids: HashMap<i16, (&'static str, u8)>,
}

static VANILLA: LazyLock<Vanilla> = LazyLock::new(|| {
    let raw: HashMap<&str, (i16, u8)> =
        serde_json::from_str(include_str!("../../../protocol/2259/vanilla.json")).unwrap();
    let mut ids = HashMap::new();
    let mut names = HashMap::new();
    for (name, (id, limit)) in raw {
        assert!(id != 0 && ids.insert(id, (name, limit)).is_none());
        if !matches!(name, "minecraft:air" | "minecraft:unknown") {
            names.insert(
                name,
                Item {
                    id,
                    ..Item::default()
                },
            );
        }
    }
    // Prefer the first placeable Creative state over the bare network ID.
    for item in CATALOG.iter().rev().filter(|item| item.block != 0) {
        if let Some(value) = names.get_mut(ids[&item.id].0) {
            *value = *item;
        }
    }
    Vanilla { names, ids }
});

impl Item {
    pub(super) fn vanilla(name: &str) -> Option<Self> {
        VANILLA.names.get(name).copied()
    }
    pub(in crate::bedrock) fn vanilla_name(self) -> Option<&'static str> {
        VANILLA.ids.get(&self.id).map(|entry| entry.0)
    }
    pub(super) fn vanilla_limit(self) -> u8 {
        VANILLA.ids.get(&self.id).map_or(64, |entry| entry.1)
    }
    pub(super) fn saved_extra(self) -> Option<String> {
        (!self.creative_extra.is_empty()).then(|| STANDARD.encode(self.creative_extra))
    }
    // Only reattach bytes from the embedded catalog, never arbitrary profile data.
    pub(super) fn restore_extra(&mut self, extra: Option<&str>) -> Result<()> {
        if self.meta == 0 && extra.is_none() {
            return Ok(());
        }
        let entry = CATALOG
            .iter()
            .find(|item| {
                (item.id, item.block, item.meta) == (self.id, self.block, self.meta)
                    && item.saved_extra().as_deref() == extra
            })
            .context("invalid saved Creative variant")?;
        self.creative_extra = entry.creative_extra;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::{Change, Inventory};

    #[test]
    fn every_creative_variant_round_trips() -> Result<()> {
        assert_eq!(VANILLA.ids.len(), 2109);
        for item in CATALOG.iter().chain(VANILLA.names.values()) {
            let mut inv = Inventory::default();
            let count = item.limit();
            assert!((1..=64).contains(&count));
            inv.apply_command(Change::Give(*item, count.into()))
                .unwrap();
            let (held, saved, offhand) = inv.save()?;
            let restored = Inventory::restore(held, saved, offhand)
                .with_context(|| format!("{:?}", item.vanilla_name()))?;
            assert_eq!(restored.hand().stack.item, *item);
        }
        Ok(())
    }
    #[test]
    fn stack_limits_and_placeable_states() {
        for (name, count) in [
            ("snowball", 16),
            ("ender_pearl", 16),
            ("bow", 1),
            ("copper_sword", 1),
            ("copper_helmet", 1),
            ("shield", 1),
            ("elytra", 1),
            ("trident", 1),
            ("water_bucket", 1),
            ("bucket", 16),
            ("arrow", 64),
            ("purple_shulker_box", 1),
            ("diamond", 64),
            ("splash_potion", 1),
        ] {
            assert_eq!(Item::by_name(name).unwrap().limit(), count, "{name}");
        }
        for name in ["chest", "ender_chest", "shulker_box", "red_shulker_box"] {
            assert_ne!(Item::by_name(name).unwrap().block, 0, "{name}");
        }
    }
}
