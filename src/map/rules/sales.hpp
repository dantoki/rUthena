// The Sale tab of the cash shop. All maps share what is on sale (sales.rs),
// and each tells its own players about it.
int64 host_sale(t_itemid nameid, int32 what); // 0 start, 1 end, 2 amount; -1 without a sale
bool host_sale_add(t_itemid nameid, int64 start, int64 end, int64 amount);
bool host_sale_remove(t_itemid nameid);
bool host_sale_take(t_itemid nameid, int64 amount);
void host_sale_settle(t_itemid nameid, int64 left);
void host_sales_running(std::vector<int64>& items);

std::map<t_itemid, struct sale_item_data> host_sales;
// What a buyer here has taken but not got yet.
std::map<t_itemid, struct sale_item_data> host_sales_taken;
// What the players here know of: the amounts.
std::map<t_itemid, uint32> host_sales_shown;

static void sale_read_db_sql() {}
struct sale_item_data* sale_find_item(t_itemid nameid, bool onsale) {
	if (host_sales_taken.count(nameid) > 0)
		return host_sales_taken[nameid].amount > 0 ? &host_sales_taken[nameid] : nullptr;
	int64 start = host_sale(nameid, 0), now = time(nullptr);
	if (start < 0)
		return nullptr;
	struct sale_item_data* sale = &host_sales[nameid];
	sale->nameid = nameid;
	sale->start = start;
	sale->end = host_sale(nameid, 1);
	sale->amount = host_sale(nameid, 2);
	if (onsale && (sale->start > now || sale->end <= now || sale->amount == 0))
		return nullptr;
	return sale;
}
enum e_sale_add_result sale_add_item(t_itemid nameid, int32 count, time_t from, time_t to) {
	if (cash_shop_db.findItemInTab(CASHSHOP_TAB_SALE, nameid) == nullptr || from < time(nullptr) || from >= to || count <= 0)
		return SALE_ADD_FAILED;
	return host_sale_add(nameid, from, to, count) ? SALE_ADD_SUCCESS : SALE_ADD_DUPLICATE;
}
bool sale_remove_item(t_itemid nameid) {
	// The buyer has got the last one of what was taken.
	if (host_sales_taken.count(nameid) > 0) {
		host_sales_taken[nameid].amount = 0;
		return true;
	}
	return host_sale_remove(nameid);
}
void sale_notify_login(map_session_data* sd) {
	std::vector<int64> items;
	host_sales_running(items);
	for (int64 nameid : items) {
		struct sale_item_data* sale = sale_find_item(nameid, true);
		if (sale != nullptr) {
			clif_sale_start(sale, sd, SELF);
			clif_sale_amount(sale, sd, SELF);
		}
	}
}
void original_clif_sale_amount(const sale_item_data* sale, const block_list* bl, enum send_target target);
// While someone buys, the others only hear what is left in the end.
void clif_sale_amount(const sale_item_data* sale, const block_list* bl, enum send_target target) {
	if (target != ALL_CLIENT)
		original_clif_sale_amount(sale, bl, target);
}
static int32 host_show_sale(map_session_data* sd, va_list ap) {
	struct sale_item_data* sale = va_arg(ap, struct sale_item_data*);
	int32 what = va_arg(ap, int32);
	if (what == 0)
		clif_sale_end(sale, sd, SELF);
	if (what == 2)
		clif_sale_start(sale, sd, SELF);
	if (what > 0)
		clif_sale_amount(sale, sd, SELF);
	return 0;
}
// Something about the sales has changed.
void host_show_sales() {
	std::vector<int64> items;
	host_sales_running(items);
	std::vector<t_itemid> gone;
	for (auto& pair : host_sales_shown) {
		int32 i;
		ARR_FIND(0, items.size(), i, items[i] == pair.first);
		if (i == items.size())
			gone.push_back(pair.first);
	}
	for (t_itemid nameid : gone) {
		struct sale_item_data sale;
		memset(&sale, 0, sizeof(struct sale_item_data));
		sale.nameid = nameid;
		host_sales_shown.erase(nameid);
		map_foreachpc(host_show_sale, &sale, 0);
	}
	for (int64 nameid : items) {
		struct sale_item_data* sale = sale_find_item(nameid, true);
		if (sale == nullptr)
			continue;
		bool known = host_sales_shown.count(nameid) > 0;
		if (known && host_sales_shown[nameid] == sale->amount)
			continue;
		host_sales_shown[nameid] = sale->amount;
		map_foreachpc(host_show_sale, sale, known ? 1 : 2);
	}
}
static void host_settle_sales() {
	for (auto& pair : host_sales_taken)
		host_sale_settle(pair.first, pair.second.amount);
	host_sales_taken.clear();
}
// Takes all that a list wants of the Sale tab, or nothing.
static bool host_take_sales(map_session_data* sd, int32 n, const PACKET_CZ_SE_PC_BUY_CASHITEM_LIST_sub* list) {
	std::map<t_itemid, int64> wanted;
	// Something went wrong for the last buyer.
	host_settle_sales();
	for (int32 i = 0; i < n; i++) {
		if (list[i].tab == CASHSHOP_TAB_SALE)
			wanted[list[i].itemId] += list[i].amount;
	}
	for (auto& pair : wanted) {
		struct sale_item_data* sale = sale_find_item(pair.first, true);
		if (sale == nullptr || !host_sale_take(pair.first, pair.second)) {
			clif_cashshop_result(sd, pair.first, CASHSHOP_RESULT_ERROR_UNKNOWN);
			if (sale != nullptr)
				clif_sale_amount(sale, sd, SELF);
			return false;
		}
		struct sale_item_data taken;
		memcpy(&taken, sale, sizeof(struct sale_item_data));
		taken.amount = pair.second;
		host_sales_taken[pair.first] = taken;
	}
	return true;
}
bool original_cashshop_buylist(map_session_data* sd, uint32 points, int32 n, const PACKET_CZ_SE_PC_BUY_CASHITEM_LIST_sub* list);
// A list that repeats an item often enough costs nothing after an overflow.
bool cashshop_buylist(map_session_data* sd, uint32 points, int32 n, const PACKET_CZ_SE_PC_BUY_CASHITEM_LIST_sub* list) {
	if (n > MAX_INVENTORY || !sd->state.cashshop_open) {
		clif_cashshop_result(sd, 0, CASHSHOP_RESULT_ERROR_UNKNOWN);
		return false;
	}
	bool done = host_take_sales(sd, n, list) && original_cashshop_buylist(sd, points, n, list);
	host_settle_sales();
	chrif_save(sd, CSAVE_NORMAL);
	return done;
}
