// Shops of players that others find and use from other maps, with the shop
// catalogs. All maps share a list of what is open. A deal with a shop
// elsewhere takes two steps: here the customer pays, or hands over the items,
// and the shop's own map decides. The hub passes it on and brings back what
// the customer gets, by letter if they are not there any more.
struct host_shop {
	int32 kind, account_id, char_id, store_id, m, count, zenylimit;
	char name[MESSAGE_SIZE];
	int32 index[MAX_VENDING], amount[MAX_VENDING];
	uint32 price[MAX_VENDING];
	struct item items[MAX_VENDING];
};
void host_shop_note(int32 account_id, struct host_shop* shop);
bool host_shop_read(int32 account_id, struct host_shop* shop);
void host_shop_find(int32 kind, int32 m, std::vector<int64>& items, std::vector<int64>& found);

void host_tell_shop(map_session_data* sd) {
	if (!sd->state.vending && !sd->state.buyingstore) {
		host_shop_note(sd->status.account_id, nullptr);
		return;
	}
	struct host_shop shop;
	memset(&shop, 0, sizeof(struct host_shop));
	shop.account_id = sd->status.account_id;
	shop.char_id = sd->status.char_id;
	shop.m = sd->m;
	safestrncpy(shop.name, sd->message, MESSAGE_SIZE);
	if (sd->state.vending) {
		shop.kind = SEARCHTYPE_VENDING;
		shop.store_id = sd->vender_id;
		for (int32 i = 0; i < sd->vend_num; i++) {
			shop.index[i] = sd->vending[i].index;
			shop.amount[i] = sd->vending[i].amount;
			shop.price[i] = sd->vending[i].value;
			memcpy(&shop.items[i], &sd->cart.u.items_cart[sd->vending[i].index], sizeof(struct item));
		}
		shop.count = sd->vend_num;
	} else {
		shop.kind = SEARCHTYPE_BUYING_STORE;
		shop.store_id = sd->buyer_id;
		shop.zenylimit = sd->buyingstore.zenylimit;
		for (int32 i = 0; i < sd->buyingstore.slots; i++) {
			shop.amount[i] = sd->buyingstore.items[i].amount;
			shop.price[i] = sd->buyingstore.items[i].price;
			shop.items[i].nameid = sd->buyingstore.items[i].nameid;
		}
		shop.count = sd->buyingstore.slots;
	}
	host_shop_note(shop.account_id, &shop);
}
int8 vending_openvending(map_session_data& sd, const char* message, const uint8* data, int32 count, struct s_autotrader* at) {
	int8 result = original_vending_openvending(sd, message, data, count, at);
	if (sd.state.vending)
		host_tell_shop(&sd);
	return result;
}
void vending_closevending(map_session_data* sd) {
	original_vending_closevending(sd);
	host_tell_shop(sd);
}
int8 buyingstore_create(map_session_data* sd, int32 zenylimit, unsigned char result, const char* storename, const struct PACKET_CZ_REQ_OPEN_BUYING_STORE_sub* itemlist, uint32 count, struct s_autotrader* at) {
	int8 done = original_buyingstore_create(sd, zenylimit, result, storename, itemlist, count, at);
	if (sd->state.buyingstore)
		host_tell_shop(sd);
	return done;
}
void buyingstore_close(map_session_data* sd) {
	original_buyingstore_close(sd);
	host_tell_shop(sd);
}

// Whether what a shop has or wants fits what someone looks for. The rules are
// those of vending_searchall and buyingstore_searchall.
static bool host_ware_fits(const struct host_shop& shop, int32 i, const struct s_search_store_search* s) {
	if ((s->min_price && s->min_price > shop.price[i]) || (s->max_price && s->max_price < shop.price[i]))
		return false;
	if (shop.kind == SEARCHTYPE_BUYING_STORE)
		return shop.amount[i] > 0;
	if (s->card_count == 0)
		return true;
	const struct item& it = shop.items[i];
	if (itemdb_isspecial(it.card[0]))
		return false;
	int32 slots = itemdb_slots(it.nameid);
	for (int32 c = 0; c < slots && it.card[c]; c++) {
		for (uint32 k = 0; k < s->card_count; k++) {
			if (s->cardlist[k].itemId == it.card[c])
				return true;
		}
	}
	return false;
}
// Returns false if there are more than fit.
static bool host_search_shops(map_session_data& sd, e_searchstore_searchtype type, const struct s_search_store_search* s) {
	std::vector<int64> items;
	std::vector<int64> found;
	for (uint32 i = 0; i < s->item_count; i++)
		items.push_back(s->itemlist[i].itemId);
	host_shop_find(type, sd.searchstore.mapid, items, found);
	for (int64 account_id : found) {
		struct host_shop shop;
		if (account_id == sd.id || !host_shop_read(account_id, &shop))
			continue;
		for (uint32 k = 0; k < s->item_count; k++) {
			int32 i;
			ARR_FIND(0, shop.count, i, shop.items[i].nameid == s->itemlist[k].itemId);
			if (i == shop.count || !host_ware_fits(shop, i, s))
				continue;
			if (sd.searchstore.items.size() >= battle_config.searchstore_maxresults)
				return false;
			std::shared_ptr<s_search_store_info_item> ware = std::make_shared<s_search_store_info_item>();
			ware->store_id = shop.store_id;
			ware->account_id = account_id;
			safestrncpy(ware->store_name, shop.name, MESSAGE_SIZE);
			ware->nameid = shop.items[i].nameid;
			ware->amount = shop.amount[i];
			ware->price = shop.price[i];
			for (int32 c = 0; c < MAX_SLOTS; c++)
				ware->card[c] = shop.items[i].card[c];
			ware->refine = shop.items[i].refine;
			ware->enchantgrade = shop.items[i].enchantgrade;
			sd.searchstore.items.push_back(ware);
		}
	}
	return true;
}
static bool host_known_items(map_session_data& sd, const struct PACKET_CZ_SEARCH_STORE_INFO_item* list, uint32 count) {
	for (uint32 i = 0; i < count; i++) {
		if (!item_db.exists(list[i].itemId)) {
			clif_search_store_info_failed(sd, SSI_FAILED_NOTHING_SEARCH_ITEM);
			clif_search_store_info_ack(sd);
			return false;
		}
	}
	return true;
}
void searchstore_query(map_session_data& sd, e_searchstore_searchtype type, uint32 min_price, uint32 max_price, const struct PACKET_CZ_SEARCH_STORE_INFO_item* itemlist, uint32 item_count, const struct PACKET_CZ_SEARCH_STORE_INFO_item* cardlist, uint32 card_count) {
	if (!sd.searchstore.open || (type != SEARCHTYPE_VENDING && type != SEARCHTYPE_BUYING_STORE))
		return;
	time_t now = time(nullptr);
	if (sd.searchstore.nextquerytime > now) {
		clif_search_store_info_failed(sd, SSI_FAILED_LIMIT_SEARCH_TIME);
		return;
	}
	if (!sd.searchstore.uses) {
		clif_search_store_info_failed(sd, SSI_FAILED_SEARCH_CNT);
		return;
	}
	sd.searchstore.uses--;
	sd.searchstore.type = type;
	sd.searchstore.nextquerytime = now + battle_config.searchstore_querydelay;
	searchstore_clear(sd);
	if (!host_known_items(sd, itemlist, item_count) || !host_known_items(sd, cardlist, card_count))
		return;
	if (max_price < min_price)
		std::swap(min_price, max_price);
	struct s_search_store_search s;
	s.search_sd = &sd;
	s.itemlist = itemlist;
	s.cardlist = cardlist;
	s.item_count = item_count;
	s.card_count = card_count;
	s.min_price = min_price;
	s.max_price = max_price;
	if (!host_search_shops(sd, type, &s))
		clif_search_store_info_failed(sd, SSI_FAILED_OVER_MAXCOUNT);
	if (!sd.searchstore.items.empty()) {
		clif_search_store_info_ack(sd);
		sd.searchstore.pages++;
	} else {
		searchstore_clear(sd);
		clif_search_store_info_failed(sd, SSI_FAILED_NOTHING_SEARCH_ITEM);
		clif_search_store_info_ack(sd);
	}
}

// Shows the list of a shop on another map. The packets want its owner, so a
// player is made up who has what is needed for them.
static void host_show_shop(map_session_data& sd, const struct host_shop& shop) {
	std::shared_ptr<map_session_data> owner = std::make_shared<map_session_data>();
	owner->id = shop.account_id;
	owner->status.account_id = shop.account_id;
	if (shop.kind == SEARCHTYPE_VENDING) {
		owner->vender_id = shop.store_id;
		owner->vend_num = shop.count;
		for (int32 i = 0; i < shop.count; i++) {
			owner->vending[i].index = shop.index[i];
			owner->vending[i].amount = shop.amount[i];
			owner->vending[i].value = shop.price[i];
			memcpy(&owner->cart.u.items_cart[shop.index[i]], &shop.items[i], sizeof(struct item));
		}
		sd.vended_id = shop.store_id;
		clif_vendinglist(sd, *owner);
	} else {
		owner->buyer_id = shop.store_id;
		owner->buyingstore.zenylimit = shop.zenylimit;
		owner->buyingstore.slots = shop.count;
		for (int32 i = 0; i < shop.count; i++) {
			owner->buyingstore.items[i].nameid = shop.items[i].nameid;
			owner->buyingstore.items[i].amount = shop.amount[i];
			owner->buyingstore.items[i].price = shop.price[i];
		}
		clif_buyingstore_itemlist(sd, *owner);
	}
}
void searchstore_click(map_session_data& sd, uint32 account_id, int32 store_id, t_itemid nameid) {
	if (map_id2sd(account_id) != nullptr) {
		original_searchstore_click(sd, account_id, store_id, nameid);
		return;
	}
	if (!sd.searchstore.open || sd.searchstore.items.empty())
		return;
	searchstore_clearremote(sd);
	int32 i, k;
	struct host_shop shop;
	ARR_FIND(0, sd.searchstore.items.size(), i, sd.searchstore.items[i]->store_id == store_id && sd.searchstore.items[i]->account_id == account_id && sd.searchstore.items[i]->nameid == nameid);
	bool there = i < sd.searchstore.items.size() && host_shop_read(account_id, &shop) && shop.kind == sd.searchstore.type && shop.store_id == store_id;
	if (there) {
		ARR_FIND(0, shop.count, k, shop.items[k].nameid == nameid && shop.amount[k] > 0);
		there = k < shop.count;
	}
	if (!there) {
		clif_search_store_info_failed(sd, SSI_FAILED_SSILIST_CLICK_TO_OPEN_STORE);
		return;
	}
	if (sd.searchstore.effect != SEARCHSTORE_EFFECT_REMOTE) {
		// Not on this map, so there is no place to mark.
		clif_search_store_info_click_ack(sd, -1, -1);
		return;
	}
	if (!pc_can_give_items(&sd)) {
		clif_displaymessage(sd.fd, msg_txt(&sd, 246));
		return;
	}
	if (shop.kind == SEARCHTYPE_BUYING_STORE && (!battle_config.feature_buying_store || pc_istrading(&sd)))
		return;
	sd.searchstore.remote_id = account_id;
	host_show_shop(sd, shop);
}

// Deals
static void host_send_deal(int32 command, struct host_deal* deal) {
	int32 size = 4 + sizeof(struct host_deal);
	WFIFOHEAD(char_fd, size);
	WFIFOW(char_fd, 0) = command;
	WFIFOW(char_fd, 2) = size;
	memcpy(WFIFOP(char_fd, 4), deal, sizeof(struct host_deal));
	WFIFOSET(char_fd, size);
}
static void host_begin_deal(struct host_deal* deal, map_session_data* sd, const struct host_shop& shop) {
	memset(deal, 0, sizeof(struct host_deal));
	deal->kind = shop.kind == SEARCHTYPE_VENDING ? HOST_DEAL_BUY : HOST_DEAL_SELL;
	deal->char_id = sd->status.char_id;
	deal->store_char_id = shop.char_id;
	deal->store_id = shop.store_id;
	safestrncpy(deal->name, sd->status.name, NAME_LENGTH);
}
static void host_buy_elsewhere(map_session_data* sd, int32 aid, int32 uid, const uint8* data, int32 count) {
	struct host_shop shop;
	struct host_deal deal;
	if (aid == sd->id || !searchstore_queryremote(*sd, aid))
		return;
	if (sd->state.trading || !host_shop_read(aid, &shop) || shop.kind != SEARCHTYPE_VENDING || shop.store_id != uid) {
		clif_buyvending(*sd, 0, 0, PURCHASEMC_STORE_INCORRECT);
		return;
	}
	searchstore_clearremote(*sd);
	if (count < 1 || count > shop.count)
		return;
	host_begin_deal(&deal, sd, shop);
	double z = 0.;
	int32 blank = pc_inventoryblank(sd), w = 0, added = 0;
	for (int32 i = 0; i < count; i++) {
		int16 amount = RBUFW(data, 4 * i);
		int16 idx = RBUFW(data, 4 * i + 2) - 2;
		int32 j;
		if (amount <= 0)
			return;
		ARR_FIND(0, shop.count, j, shop.index[j] == idx);
		if (j == shop.count)
			return;
		z += (double)shop.price[j] * (double)amount;
		if (z > (double)sd->status.zeny || z < 0. || z > (double)MAX_ZENY) {
			clif_buyvending(*sd, idx, amount, PURCHASEMC_NO_ZENY);
			return;
		}
		w += itemdb_weight(shop.items[j].nameid) * amount;
		if (w + sd->weight > sd->max_weight) {
			clif_buyvending(*sd, idx, amount, PURCHASEMC_OVERWEIGHT);
			return;
		}
		if (shop.amount[j] < amount) {
			clif_buyvending(*sd, idx, shop.amount[j], PURCHASEMC_OUT_OF_STOCK);
			return;
		}
		shop.amount[j] -= amount;
		int32 how = pc_checkadditem(sd, shop.items[j].nameid, amount);
		if (how == CHKADDITEM_OVERAMOUNT || (how == CHKADDITEM_NEW && ++added > blank))
			return;
		deal.index[i] = idx;
		deal.amount[i] = amount;
		deal.price[i] = shop.price[j];
		memcpy(&deal.items[i], &shop.items[j], sizeof(struct item));
	}
	deal.count = count;
	deal.zeny = (int32)z;
	if (pc_payzeny(sd, deal.zeny, LOG_TYPE_VENDING, shop.char_id) != 0)
		return;
	host_save_player(sd);
	host_send_deal(0x3f12, &deal);
}
void vending_purchasereq(map_session_data* sd, int32 aid, int32 uid, const uint8* data, int32 count) {
	if (map_id2sd(aid) == nullptr) {
		host_buy_elsewhere(sd, aid, uid, data, count);
		return;
	}
	original_vending_purchasereq(sd, aid, uid, data, count);
	map_session_data* vsd = map_id2sd(aid);
	if (vsd != nullptr && vsd->state.vending)
		host_tell_shop(vsd);
}
static void host_sell_elsewhere(map_session_data* sd, int32 aid, int32 uid, const struct PACKET_CZ_REQ_TRADE_BUYING_STORE_sub* itemlist, int32 count) {
	struct host_shop shop;
	struct host_deal deal;
	if (count < 1)
		return;
	if (!battle_config.feature_buying_store || pc_istrading(sd) || !pc_can_give_items(sd) || !searchstore_queryremote(*sd, aid)
		|| !host_shop_read(aid, &shop) || shop.kind != SEARCHTYPE_BUYING_STORE || shop.store_id != uid || count > MAX_BUYINGSTORE_SLOTS) {
		clif_buyingstore_trade_failed_seller(sd, BUYINGSTORE_TRADE_SELLER_FAILED, 0);
		return;
	}
	searchstore_clearremote(*sd);
	host_begin_deal(&deal, sd, shop);
	int64 zeny = 0;
	for (int32 i = 0; i < count; i++) {
		int32 index = itemlist[i].index - 2, amount = itemlist[i].amount, k, j;
		t_itemid nameid = itemlist[i].itemId;
		ARR_FIND(0, i, k, deal.index[k] == index);
		ARR_FIND(0, shop.count, j, shop.items[j].nameid == nameid);
		struct item* it = index >= 0 && index < MAX_INVENTORY ? &sd->inventory.u.items_inventory[index] : nullptr;
		if (k < i || j == shop.count || amount <= 0 || it == nullptr || sd->inventory_data[index] == nullptr || it->nameid != nameid || it->amount < amount
			|| it->equip != 0 || it->expire_time || (it->bound && !pc_can_give_bounded_items(sd))
			|| !itemdb_cantrade(it, pc_get_group_level(sd), pc_get_group_level(sd)) || memcmp(it->card, buyingstore_blankslots, sizeof(buyingstore_blankslots))) {
			clif_buyingstore_trade_failed_seller(sd, BUYINGSTORE_TRADE_SELLER_FAILED, nameid);
			return;
		}
		if (shop.amount[j] < amount) {
			clif_buyingstore_trade_failed_seller(sd, BUYINGSTORE_TRADE_SELLER_COUNT, nameid);
			return;
		}
		shop.amount[j] -= amount;
		zeny += (int64)shop.price[j] * amount;
		if (zeny > shop.zenylimit || zeny + sd->status.zeny > MAX_ZENY) {
			clif_buyingstore_trade_failed_seller(sd, BUYINGSTORE_TRADE_SELLER_ZENY, nameid);
			return;
		}
		deal.index[i] = index;
		deal.amount[i] = amount;
		deal.price[i] = shop.price[j];
		memcpy(&deal.items[i], it, sizeof(struct item));
		deal.items[i].amount = amount;
	}
	deal.count = count;
	for (int32 i = 0; i < count; i++) {
		pc_delitem(sd, deal.index[i], deal.amount[i], 1, 0, LOG_TYPE_BUYING_STORE);
		clif_buyingstore_delete_item(sd, deal.index[i], deal.amount[i], deal.price[i]);
	}
	host_save_player(sd);
	host_send_deal(0x3f12, &deal);
}
void buyingstore_trade(map_session_data* sd, uint32 account_id, uint32 buyer_id, const struct PACKET_CZ_REQ_TRADE_BUYING_STORE_sub* itemlist, uint32 count) {
	if (map_id2sd(account_id) == nullptr) {
		host_sell_elsewhere(sd, account_id, buyer_id, itemlist, count);
		return;
	}
	original_buyingstore_trade(sd, account_id, buyer_id, itemlist, count);
	map_session_data* pl_sd = map_id2sd(account_id);
	if (pl_sd != nullptr && pl_sd->state.buyingstore)
		host_tell_shop(pl_sd);
}

// The shop's part of a deal. If it fails, everything goes back.
static bool host_deal_buy(map_session_data* vsd, struct host_deal* deal) {
	if (!vsd->state.vending || vsd->vender_id != deal->store_id)
		return false;
	int32 left[MAX_VENDING], place[MAX_VENDING], j;
	double z = 0.;
	for (int32 i = 0; i < vsd->vend_num; i++)
		left[i] = min(vsd->vending[i].amount, vsd->cart.u.items_cart[vsd->vending[i].index].amount);
	for (int32 i = 0; i < deal->count; i++) {
		ARR_FIND(0, vsd->vend_num, j, vsd->vending[j].index == deal->index[i]);
		if (j == vsd->vend_num || vsd->vending[j].value != deal->price[i] || left[j] < deal->amount[i]
			|| vsd->cart.u.items_cart[deal->index[i]].nameid != deal->items[i].nameid)
			return false;
		left[j] -= deal->amount[i];
		place[i] = j;
		z += (double)deal->price[i] * (double)deal->amount[i];
	}
	if (z != deal->zeny || z + vsd->status.zeny > (double)MAX_ZENY)
		return false;
	pc_getzeny(vsd, (int32)vending_calc_tax(vsd, z), LOG_TYPE_VENDING, deal->char_id);
	for (int32 i = 0; i < deal->count; i++) {
		int32 idx = deal->index[i], amount = deal->amount[i];
		memcpy(&deal->items[i], &vsd->cart.u.items_cart[idx], sizeof(struct item));
		deal->items[i].amount = amount;
		vsd->vending[place[i]].amount -= amount;
		pc_cart_delitem(vsd, idx, amount, 0, LOG_TYPE_VENDING);
		clif_vendingreport(*vsd, idx, amount, deal->char_id, (int32)vending_calc_tax(vsd, (double)deal->price[i] * (double)amount));
		if (battle_config.buyer_name) {
			char text[256];
			sprintf(text, msg_txt(vsd, 265), deal->name);
			clif_messagecolor(vsd, color_table[COLOR_LIGHT_GREEN], text, false, SELF);
		}
	}
	int32 cursor = 0;
	for (int32 i = 0; i < vsd->vend_num; i++) {
		if (vsd->vending[i].amount == 0)
			continue;
		vsd->vending[cursor].index = vsd->vending[i].index;
		vsd->vending[cursor].amount = vsd->vending[i].amount;
		vsd->vending[cursor].value = vsd->vending[i].value;
		cursor++;
	}
	vsd->vend_num = cursor;
	deal->zeny = 0;
	host_tell_shop(vsd);
	chrif_save(vsd, CSAVE_INVENTORY | CSAVE_CART);
	if (vsd->state.autotrade && cursor == 0) {
		vending_closevending(vsd);
		map_quit(vsd);
	}
	return true;
}
static bool host_same_stack(map_session_data* sd, const struct item* it) {
	for (int32 i = 0; i < MAX_INVENTORY; i++) {
		const struct item& have = sd->inventory.u.items_inventory[i];
		if (have.nameid == it->nameid && have.bound == it->bound && have.expire_time == 0 && have.unique_id == it->unique_id && memcmp(have.card, it->card, sizeof(have.card)) == 0)
			return true;
	}
	return false;
}
static bool host_deal_sell(map_session_data* pl_sd, struct host_deal* deal) {
	if (!battle_config.feature_buying_store || !pl_sd->state.buyingstore || pl_sd->buyer_id != deal->store_id)
		return false;
	if (pl_sd->status.zeny < pl_sd->buyingstore.zenylimit)
		pl_sd->buyingstore.zenylimit = pl_sd->status.zeny;
	int32 blank = pc_inventoryblank(pl_sd), added = 0, w = 0, place[MAX_VENDING], left[MAX_BUYINGSTORE_SLOTS], j;
	int64 zeny = 0;
	for (int32 i = 0; i < pl_sd->buyingstore.slots; i++)
		left[i] = pl_sd->buyingstore.items[i].amount;
	for (int32 i = 0; i < deal->count; i++) {
		t_itemid nameid = deal->items[i].nameid;
		ARR_FIND(0, pl_sd->buyingstore.slots, j, pl_sd->buyingstore.items[j].nameid == nameid);
		if (j == pl_sd->buyingstore.slots || pl_sd->buyingstore.items[j].price != deal->price[i] || left[j] < deal->amount[i])
			return false;
		left[j] -= deal->amount[i];
		place[i] = j;
		w += itemdb_weight(nameid) * deal->amount[i];
		zeny += (int64)deal->price[i] * deal->amount[i];
		int32 how = pc_checkadditem(pl_sd, nameid, pl_sd->buyingstore.items[j].amount - left[j]);
		// Those that are bound or have a name do not take others in.
		if (how == CHKADDITEM_EXIST && !host_same_stack(pl_sd, &deal->items[i]))
			how = CHKADDITEM_NEW;
		if (how == CHKADDITEM_OVERAMOUNT || (how == CHKADDITEM_NEW && ++added > blank))
			return false;
	}
	if (w + pl_sd->weight > pl_sd->max_weight || zeny > pl_sd->buyingstore.zenylimit)
		return false;
	for (int32 i = 0; i < deal->count; i++) {
		int32 price = deal->price[i] * deal->amount[i];
		pc_additem(pl_sd, &deal->items[i], deal->amount[i], LOG_TYPE_BUYING_STORE);
		pl_sd->buyingstore.items[place[i]].amount -= deal->amount[i];
		pc_payzeny(pl_sd, price, LOG_TYPE_BUYING_STORE, deal->char_id);
		pl_sd->buyingstore.zenylimit -= price;
		clif_buyingstore_update_item(pl_sd, deal->items[i].nameid, deal->amount[i], deal->char_id, price);
	}
	deal->zeny = zeny;
	deal->count = 0;
	chrif_save(pl_sd, CSAVE_NORMAL | CSAVE_INVENTORY);
	ARR_FIND(0, pl_sd->buyingstore.slots, j, pl_sd->buyingstore.items[j].amount != 0);
	if (j == pl_sd->buyingstore.slots)
		clif_buyingstore_trade_failed_buyer(pl_sd, BUYINGSTORE_TRADE_BUYER_NO_ITEMS);
	else if (pl_sd->buyingstore.zenylimit == 0)
		clif_buyingstore_trade_failed_buyer(pl_sd, BUYINGSTORE_TRADE_BUYER_ZENY);
	else {
		host_tell_shop(pl_sd);
		return true;
	}
	buyingstore_close(pl_sd);
	if (pl_sd->state.autotrade)
		map_quit(pl_sd);
	return true;
}
void host_deal_here(int32 fd) {
	struct host_deal deal;
	memcpy(&deal, RFIFOP(fd, 4), sizeof(struct host_deal));
	map_session_data* sd = map_charid2sd(deal.store_char_id);
	int32 paid = deal.zeny;
	deal.done = sd != nullptr && (deal.kind == HOST_DEAL_BUY ? host_deal_buy(sd, &deal) : host_deal_sell(sd, &deal));
	if (deal.kind == HOST_DEAL_BUY && !deal.done)
		deal.count = 0;
	// What was paid, for the achievements of the customer.
	else if (deal.kind == HOST_DEAL_BUY)
		deal.done = max(paid, 1);
	host_send_deal(0x3f13, &deal);
}
// Only clients before 2010 send this, and it does not say which shop they saw.
void clif_parse_PurchaseReq(int32 fd, map_session_data* sd) {}
