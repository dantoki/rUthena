//! NPC shops. rAthena's functions sell and buy; this makes the shops they ask
//! for, once somebody uses one.

use rusthena_cpp::{Obj, Value};
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server;
use rusthena_script::file::ShopKind;

use super::stocks::Goods;
use crate::map::Map;
use crate::npc::{FIRST_ID, Kind, NOWHERE, Npc};

impl Map {
    /// The shop with this number, with what it has now.
    pub(super) fn shop(&mut self, id: u32) -> Option<Obj> {
        if id < FIRST_ID {
            return None;
        }
        let npc = self.game.npc(id)?;
        let Kind::Shop(shop) = &npc.kind else { return self.npc_record(&npc) };
        let known = self.engine.shops.get(&id).copied();
        let (unit, version) = match known {
            Some(known) => known,
            None => {
                let program = self.program()?;
                // A shop without a place or a look can be opened from anywhere.
                const ANYWHERE: i64 = -1;
                let place = self.map_of_npc(&npc);
                let class = if place == ANYWHERE { ANYWHERE } else { npc.sprite.map_or(0, i64::from) };
                let [shown, name, currency] =
                    [&npc.shown, &npc.name, &shop.currency].map(|t| program.new_text(self, t.clone()));
                let [number, kind, place, class] = [i64::from(id), shop.kind as i64, place, class].map(Value::Int);
                let mut args = [number, kind, shown, name, place, class, currency, shop.discount.into()];
                let unit = self.rule("host_shop", &mut args).obj().ok()?;
                let goods = shop.wares.iter().map(|w| [w.item.into(), w.price, w.amount, 0]).collect();
                self.engine.shops.insert(id, (unit, None));
                self.fill_shop(unit, goods);
                (unit, None)
            }
        };
        let news = self.exits.as_ref().and_then(|e| e.stocks.since(&npc.name, version, shop));
        if let Some((version, goods)) = news {
            self.engine.shops.insert(id, (unit, Some(version)));
            self.fill_shop(unit, goods);
        }
        self.tell_npc(&npc, unit);
        Some(unit)
    }

    /// The number of the map of an NPC, or -1 for one without a place.
    fn map_of_npc(&self, npc: &Npc) -> i64 {
        const ANYWHERE: i64 = -1;
        const ELSEWHERE: i64 = -2;
        match npc.map.as_str() {
            NOWHERE => ANYWHERE,
            map => self.game.map_number(map).map_or(ELSEWHERE, i64::from),
        }
    }

    /// The record of an NPC that is no shop, as it is right now.
    fn npc_record(&mut self, npc: &Npc) -> Option<Obj> {
        let known = self.engine.shops.get(&npc.id).copied();
        let unit = match known {
            Some((unit, _)) => unit,
            None => {
                let program = self.program()?;
                let [shown, name] = [&npc.shown, &npc.name].map(|t| program.new_text(self, t.clone()));
                let (width, height) = npc.touch.map_or((-1, -1), |(x, y)| (i64::from(x), i64::from(y)));
                let portal = matches!(npc.kind, Kind::Portal { .. });
                let [id, place, width, height] =
                    [i64::from(npc.id), self.map_of_npc(npc), width, height].map(Value::Int);
                let mut args = [id, portal.into(), shown, name, place, width, height];
                let unit = self.rule("host_npc", &mut args).obj().ok()?;
                self.engine.shops.insert(npc.id, (unit, None));
                unit
            }
        };
        self.tell_npc(npc, unit);
        Some(unit)
    }

    fn fill_shop(&mut self, unit: Obj, goods: Goods) {
        self.rule("host_shop_empty", &mut [Value::Obj(unit), Value::Int(goods.len() as i64)]);
        for [item, price, amount, added] in goods {
            let numbers = [item, price, amount, added].map(Value::Int);
            self.rule("host_shop_ware", &mut [&[Value::Obj(unit)], &numbers[..]].concat());
        }
    }

    /// Something was bought, or a script changed the shop.
    pub(super) fn tell_stock(&mut self, unit: Obj) {
        let id = self.int(unit, "id") as u32;
        let Some(npc) = self.game.npc(id) else { return };
        let Kind::Shop(shop) = &npc.kind else { return };
        let mut goods = Goods::new();
        if shop.kind == ShopKind::Barter {
            let list = self.rule("host_barter_stock", &mut [Value::Obj(unit)]);
            let stock = list.obj().ok().and_then(|l| self.engine.state.list(l)).map_or(&[][..], Vec::as_slice);
            let number = |v: &Value| v.int().unwrap_or(0);
            goods.extend(stock.chunks_exact(2).map(|s| [number(&s[0]), 0, number(&s[1]), 0]));
        } else {
            let list = self.part(unit, "u").and_then(|u| self.part(u, "shop"));
            let Some((list, wares)) = list.and_then(|s| Some((s, self.part(s, "shop_item")?))) else { return };
            for at in 0..self.int(list, "count") as usize {
                if let Ok(ware) = self.entry(wares, at).obj() {
                    goods.push(["nameid", "value", "qty", "flag"].map(|f| self.int(ware, f)));
                }
            }
        }
        let Some(exits) = self.exits.clone() else { return };
        let (version, record) = exits.stocks.set(&npc.name, shop.kind, goods);
        self.engine.shops.insert(id, (unit, Some(version)));
        self.engine.records.extend(record);
    }

    /// A script changed what a shop has.
    pub(super) fn shop_changed(&mut self, name: &str) {
        let Some(id) = self.game.npc_named(name).map(|n| n.id) else { return };
        self.with_rules(|map| {
            if let Some(shop) = map.shop(id) {
                map.tell_stock(shop);
            }
        });
    }

    pub(crate) fn click_shop(&mut self, id: u32, npc: u32) {
        self.with_rules(|map| {
            if let (Some(unit), Some(shop)) = (map.unit(id), map.shop(npc)) {
                map.rule("npc_click", &mut [Value::Obj(unit), Value::Obj(shop)]);
            }
        });
    }

    /// Lets a player's shop go on without a client.
    pub(crate) fn autotrade(&mut self, id: u32, minutes: i64) -> bool {
        let stays = self.unit_rule("host_autotrade", id, &[Value::Int(minutes)]).truth();
        if stays && let Some(player) = self.players.get(&id) {
            const TRADING: u8 = 15;
            player.send(server::notify_ban(TRADING));
            player.link.stay();
        }
        stays
    }

    /// The NPC is gone.
    pub(crate) fn forget_shop(&mut self, npc: u32) {
        self.engine.npcs.remove(&npc);
        self.engine.special_npcs.remove(&npc);
        self.engine.quest_npcs.remove(&npc);
        if let Some((unit, _)) = self.engine.shops.remove(&npc) {
            self.rule("host_npc_gone", &mut [Value::Obj(unit)]);
            self.free(unit);
        }
    }

    /// Notes what a player sells before the rules begin anew.
    pub(crate) fn keep_shop(&mut self, id: u32) {
        let Some(character) = self.players.get(&id).map(|p| p.saved.character.id) else { return };
        self.with_rules(|map| {
            let Some(unit) = map.unit(id) else { return };
            map.rule("host_keep_trade", &mut [rusthena_cpp::Value::Obj(unit)]);
            let noted = map.engine.records.extract_if(.., |r| r.kind == super::AUTOTRADE && r.id == character);
            let data: Vec<_> = noted.filter_map(|r| r.data).collect();
            if let (Some(data), Some(exits)) = (data.last(), &map.exits) {
                exits.stocks.keep(character, data);
            }
        });
    }

    /// Opens the shop from before a restart, or forgets it if the player came
    /// back without it.
    pub(crate) fn reopen_shop(&mut self, id: u32, renewed: bool) {
        if self.has_rules() {
            let stays = self.players.get(&id).is_some_and(|p| p.link.stays());
            self.unit_rule("host_reopen", id, &[stays.into(), renewed.into()]);
        }
    }

    /// Whether rAthena would let a player do this now.
    pub(crate) fn may(&mut self, id: u32, request: &MapRequest) -> bool {
        let (what, index) = match request {
            MapRequest::Drop { slot, .. } => (1, i64::from(*slot)),
            MapRequest::PickUp { .. } => (2, 0),
            _ => (0, 0),
        };
        self.unit_rule("host_may", id, &[Value::Int(what), Value::Int(index)]).truth()
    }

    /// Hands what clients want from a shop to rAthena.
    pub(crate) fn shop_by_rules(&mut self, id: u32, request: MapRequest) {
        let packet = |command: u16, rows: Vec<u8>| {
            let length = rows.len() as u16 + 4;
            [&command.to_le_bytes()[..], &length.to_le_bytes(), &rows].concat()
        };
        let packet = match request {
            MapRequest::ShopOpen { id: npc, sell } => {
                let hidden = |p| self.npcs.get(&npc).is_some_and(|s| !s.visible_to(p));
                if self.players.get(&id).is_none_or(hidden) {
                    return;
                }
                [&0x00c5u16.to_le_bytes()[..], &npc.to_le_bytes(), &[sell.into()]].concat()
            }
            MapRequest::ShopBuy(list) => {
                let row = |(item, amount): &(u32, u16)| [&amount.to_le_bytes()[..], &item.to_le_bytes()].concat();
                packet(0x00c8, list.iter().flat_map(row).collect())
            }
            MapRequest::ShopSell(list) => {
                let row = |(slot, amount): &(u16, u16)| [(slot + 2).to_le_bytes(), amount.to_le_bytes()].concat();
                packet(0x00c9, list.iter().flat_map(row).collect())
            }
            _ => return,
        };
        self.rule_request(id, &packet, self.clock);
    }
}
