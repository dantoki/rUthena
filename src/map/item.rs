//! What players do with items: pick up, drop, use, wear, buy and sell.

use rusthena_data::{GameData, Item, ItemType};
use rusthena_plugins::Hook;
use rusthena_protocol::play::{self, Bought, Equip, Offer, PickUp};
use rusthena_script::file::{ShopKind, Ware};

use crate::map::{Floor, Map, distance, sees};
use crate::npc::Kind;
use crate::pc::{Player, Stack, pickup_failed};
use crate::status::{may_use, place};
use crate::talk::Running;

const REACH: u16 = 2;
/// Items are reserved for the best attackers for a while, one after another.
const RESERVED_MS: [u64; 3] = [3_000, 5_000, 7_000];
const USE_DELAY_MS: u64 = 100;
const SOLD: u16 = 7;
const MAX_SHOP_LINES: usize = 100;

impl Map {
    pub(crate) fn pick_up(&mut self, id: u32, item: u32, now: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(floor) = self.items.get(&item).filter(|i| sees(i.pos, player.pos())) else {
            player.pickup = None;
            return;
        };
        if distance(floor.pos, player.pos()) > REACH {
            // The client walks there itself; try again when it arrives.
            player.pickup = player.walk.is_some().then_some(item);
            return;
        }
        player.pickup = None;
        let age = now.saturating_sub(floor.dropped);
        let reserved = floor.owners.iter().zip(RESERVED_MS).any(|(owner, until)| *owner != id && age < until);
        let mine = floor.owners.iter().zip(RESERVED_MS).position(|(owner, _)| *owner == id);
        let allowed = match mine {
            Some(0) => true,
            Some(rank) => age >= RESERVED_MS[rank - 1],
            None => !reserved,
        };
        if !allowed {
            player.send(pickup_failed(PickUp::Failed));
            return;
        }
        match player.give(&self.game.data, floor.stack.clone()) {
            Ok(()) => {
                player.sync(&self.game.data);
                let pos = player.pos();
                let blow = play::Blow {
                    from: id,
                    to: item,
                    tick: now as u32,
                    attack_motion: 0,
                    damage_motion: 0,
                    damage: 0,
                    action: play::Action::PickUp,
                };
                self.show(pos, 0, &play::action(&blow));
                self.remove_item(item);
            }
            Err(reason) => player.send(pickup_failed(reason)),
        }
    }

    pub(crate) fn throw(&mut self, id: u32, slot: u16, amount: u16, now: u64) {
        let game = self.game.clone();
        let no_drop = self.has_flag("nodrop");
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let allowed = player.stack(slot).is_some_and(|s| {
            let item = game.data.items.get(s.item);
            s.worn == 0 && amount > 0 && s.amount >= amount && item.is_some_and(|i| !i.no_drop) && !no_drop
        });
        let taken = if allowed { player.take(&game.data, slot, amount, 0) } else { None };
        let Some(stack) = taken else {
            player.send(play::item_thrown(slot, 0));
            return;
        };
        player.sync(&game.data);
        let pos = player.pos();
        self.drop_item(Floor { stack, pos, owners: vec![] }, now);
        // Whoever picks it up may be saved first, and then both would have it
        // after a crash.
        if self.has_rules() {
            self.unit_rule("chrif_save", id, &[rusthena_cpp::Value::Int(0)]);
        }
    }

    pub(crate) fn use_item(&mut self, id: u32, slot: u16, now: u64) {
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(stack) = player.stack(slot).cloned() else {
            return;
        };
        let item = game.data.items.get(stack.item).filter(|i| i.kind.is_usable());
        let c = &player.saved.character;
        let usable = item.filter(|i| {
            now >= player.item_ready
                && stack.identified
                && (i.level_min..=i.level_max).contains(&c.base_level)
                && i.male.is_none_or(|male| male == c.male)
                && may_use(&game.data.jobs, i, c.job)
        });
        let Some(item) = usable else {
            player.send(play::item_used(slot, stack.item, id, stack.amount, false));
            return;
        };
        let stopped = self.is_stopped(Hook::BeforeItemUse, &[id, item.id], "");
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        // The plugin may have taken the item away.
        let left = player.stack(slot).filter(|s| s.item == item.id).map_or(0, |s| s.amount);
        if stopped || left == 0 {
            player.send(play::item_used(slot, item.id, id, left, false));
            return;
        }
        player.item_ready = now + USE_DELAY_MS;
        if !item.keeps {
            player.take(&game.data, slot, 1, 0);
        }
        let left = player.stack(slot).map_or(0, |s| s.amount);
        player.sync(&game.data);
        let pos = player.pos();
        self.show(pos, 0, &play::item_used(slot, item.id, id, left, true));
        if let (Some(program), Some(npc)) =
            (item.script.program(&item.aegis, &game.data.names), game.npcs.get(crate::npc::FIRST_ID))
        {
            self.run_script(Some(id), Running::new(program, 0, npc.clone()), now);
        }
        self.after(Hook::AfterItemUse, &[id, item.id], "");
    }

    pub(crate) fn equip(&mut self, id: u32, slot: u16, wanted: u32) {
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let refuse = |player: &Player, why| player.send(play::equipped(slot, 0, 0, why));
        let Some(stack) = player.stack(slot).cloned() else {
            return;
        };
        let wearable = |i: &&std::sync::Arc<Item>| i.kind.is_equipment() || i.kind == ItemType::Ammo;
        let Some(item) = game.data.items.get(stack.item).filter(wearable) else {
            return refuse(player, Equip::Refused);
        };
        let c = &player.saved.character;
        if !(item.level_min..=item.level_max).contains(&c.base_level) {
            return refuse(player, Equip::LevelTooLow);
        }
        let allowed = stack.identified
            && !stack.damaged
            && stack.worn == 0
            && item.male.is_none_or(|male| male == c.male)
            && may_use(&game.data.jobs, item, c.job);
        let Some(places) = Some(places_for(player, item, wanted)).filter(|p| allowed && *p != 0) else {
            return refuse(player, Equip::Refused);
        };
        while let Some(old) = player.worn_at(places) {
            take_off(player, old);
        }
        if let Some(Some(stack)) = player.saved.inventory.get_mut(usize::from(slot)) {
            stack.worn = places;
        }
        if item.kind == ItemType::Ammo {
            player.send(play::arrow_equipped(slot));
        }
        player.send(play::equipped(slot, places, item.view, Equip::Ok));
        self.dress(id);
    }

    pub(crate) fn unequip(&mut self, id: u32, slot: u16) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if player.stack(slot).is_some_and(|s| s.worn != 0) {
            take_off(player, slot);
            self.dress(id);
        }
    }

    /// Applies a change of equipment to stats and looks.
    pub(crate) fn dress(&mut self, id: u32) {
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let old = player.saved.character.clone();
        let changed = player.recalculate(&game.data);
        player.sync(&game.data);
        if !changed {
            return;
        }
        let new = player.saved.character.clone();
        use play::part;
        if (old.weapon, old.shield) != (new.weapon, new.shield) {
            self.show_looks(id, part::WEAPON, new.weapon, new.shield);
        }
        for (part, before, after) in [
            (part::HEAD_TOP, old.head_top, new.head_top),
            (part::HEAD_MID, old.head_mid, new.head_mid),
            (part::HEAD_LOW, old.head_low, new.head_low),
        ] {
            if before != after {
                self.show_looks(id, part, after.into(), 0);
            }
        }
    }

    // Shops

    /// The shop's goods, if the player may trade there now.
    fn shop_goods(&self, id: u32, npc: u32) -> Option<Vec<(u32, u32)>> {
        let player = self.players.get(&id)?;
        let standing = self.npcs.get(&npc);
        let near = standing.is_some_and(|s| sees(s.pos, player.pos()) && s.visible_to(player));
        // Scripts may open shops that stand nowhere.
        if !near && player.shop != Some(npc) {
            return None;
        }
        let Kind::Shop(shop) = &self.game.npc(npc)?.kind else {
            return None;
        };
        let price = |ware: &Ware| {
            let default = self.game.data.items.get(ware.item)?.buy;
            Some((ware.item, u32::try_from(ware.price).unwrap_or(default)))
        };
        Some(shop.wares.iter().filter(|_| shop.kind == ShopKind::Zeny).filter_map(price).collect())
    }

    pub(crate) fn shop_open(&mut self, id: u32, npc: u32, sell: bool) {
        let Some(goods) = self.shop_goods(id, npc) else {
            return;
        };
        let data = &self.game.data;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.shop = Some(npc);
        if sell {
            let list: Vec<_> = (0u16..)
                .zip(&player.saved.inventory)
                .filter_map(|(slot, s)| Some((slot, sell_price(data, s.as_ref()?)?)))
                .map(|(slot, price)| (slot, price, price))
                .collect();
            player.send(play::shop_sell_list(&list));
        } else {
            let offer = |(id, price): &(u32, u32)| {
                let item = data.items.get(*id)?;
                Some(Offer {
                    item: *id,
                    price: *price,
                    discounted: *price,
                    kind: item.kind as u8,
                    sprite: item.view,
                    location: item.locations,
                })
            };
            player.send(play::shop_buy_list(&goods.iter().filter_map(offer).collect::<Vec<_>>()));
        }
    }

    pub(crate) fn shop_buy(&mut self, id: u32, list: &[(u32, u16)]) {
        let Some(npc) = self.players.get(&id).and_then(|p| p.shop) else {
            return;
        };
        let goods = self.shop_goods(id, npc);
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.shop = None;
        let result = goods.map_or(Bought::NoSpace, |goods| buy(player, &game.data, &goods, list));
        player.send(play::shop_bought(result));
        player.sync(&game.data);
    }

    pub(crate) fn shop_sell(&mut self, id: u32, list: &[(u16, u16)]) {
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let open = player.shop.take().is_some();
        let sum = if open { sale(player, &game.data, list) } else { None };
        let Some(sum) = sum else {
            player.send(play::shop_sold(false));
            return;
        };
        for (slot, amount) in list {
            player.take(&game.data, *slot, *amount, SOLD);
        }
        player.change_zeny(sum);
        player.sync(&game.data);
        player.send(play::shop_sold(true));
    }
}

fn buy(player: &mut Player, data: &GameData, goods: &[(u32, u32)], list: &[(u32, u16)]) -> Bought {
    if list.is_empty() || list.len() > MAX_SHOP_LINES {
        return Bought::NoSpace;
    }
    let (mut cost, mut wanted) = (0u64, Vec::new());
    for (id, amount) in list {
        let found = goods.iter().find(|(item, _)| item == id).zip(data.items.get(*id));
        // One line may hold only one piece of equipment.
        let valid = found.filter(|(_, item)| *amount > 0 && (item.kind.stacks() || *amount == 1));
        let Some(((_, price), _)) = valid else {
            return Bought::NoSpace;
        };
        cost += u64::from(*price) * u64::from(*amount);
        match wanted.iter_mut().find(|(item, _)| item == id) {
            Some((_, sum)) => *sum += u32::from(*amount),
            None => wanted.push((*id, u32::from(*amount))),
        }
    }
    if cost > player.saved.character.zeny.into() {
        return Bought::NoMoney;
    }
    if !player.has_room(data, &wanted) {
        return Bought::TooHeavy;
    }
    player.change_zeny(-(cost as i64));
    for (item, amount) in list {
        // There is room for all of it, so this cannot fail.
        let _ = player.give(data, Stack::new(*item, *amount));
    }
    Bought::Ok
}

/// What a sale brings, or `None` if any part of it is invalid.
fn sale(player: &Player, data: &GameData, list: &[(u16, u16)]) -> Option<i64> {
    let mut seen = std::collections::HashSet::new();
    let mut sum = 0i64;
    for (slot, amount) in list {
        let stack = player.stack(*slot).filter(|s| *amount > 0 && s.amount >= *amount)?;
        // Naming a slot twice would pay twice.
        if !seen.insert(*slot) {
            return None;
        }
        sum += i64::from(sell_price(data, stack)?) * i64::from(*amount);
    }
    (!list.is_empty()).then_some(sum)
}

fn sell_price(data: &GameData, stack: &Stack) -> Option<u32> {
    let item = data.items.get(stack.item)?;
    (stack.worn == 0 && !item.no_sell).then_some(item.sell)
}

/// The places an item will take, from those it fits and the client asked for.
fn places_for(player: &Player, item: &Item, wanted: u32) -> u32 {
    if item.kind == ItemType::Ammo {
        return place::AMMO;
    }
    let fits = item.locations;
    if fits & place::ACCESSORIES == place::ACCESSORIES {
        // Fits either hand: the asked one, or the free one.
        return match wanted & place::ACCESSORIES {
            place::ACCESSORY_LEFT => place::ACCESSORY_LEFT,
            place::ACCESSORY_RIGHT => place::ACCESSORY_RIGHT,
            _ if player.worn_at(place::ACCESSORY_RIGHT).is_none() => place::ACCESSORY_RIGHT,
            _ if player.worn_at(place::ACCESSORY_LEFT).is_none() => place::ACCESSORY_LEFT,
            _ => place::ACCESSORY_RIGHT,
        };
    }
    fits
}

pub(crate) fn take_off(player: &mut Player, slot: u16) {
    if let Some(Some(stack)) = player.saved.inventory.get_mut(usize::from(slot)) {
        let places = std::mem::take(&mut stack.worn);
        player.send(play::unequipped(slot, places, true));
    }
}
