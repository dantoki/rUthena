// What the rules use from parts of rAthena that are not read.
const char* db_path = "db";
const char* conf_path = "conf";
int32 db_use_sqldbs = 0;
int32 night_flag;
bool agit_flag;
bool agit2_flag;
bool agit3_flag;
int32 npc_sc_display_ers;
t_tick last_tick;
unsigned long color_table[COLOR_MAX];
CastleDatabase castle_db;
GuildDatabase guild_db;
enum { SQL_ERROR = -1, SQL_SUCCESS = 0 };
#define MAX_MAPINDEX 2000
// Maps have one number here, and only know themselves.
#define map_id2index(id) (id)
#define INT32_C(value) value
// Grows when something is written into it.
uint8 packet_buffer[0];
int32 potion_flag, potion_hp, potion_sp, potion_per_hp, potion_per_sp, potion_target;
#define NLP_MARK "", 0, ""
#define CHAR_MAX 127
#define CHAR_MIN (-128)
#define nullpo_info(...) ShowError("null")
struct inter_conf inter_config;
// Only used to take a cart away.
bool socket_send(int32 fd, PACKET_ZC_CARTOFF& packet) {
	clif_send(&packet, sizeof(packet), map_id2sd(fd), SELF);
	return true;
}
// Like the original, which is a template.
bool SkillDatabase::parseNode(const std::string& nodeName, const std::string& subNodeName, const ryml::NodeRef& node, std::vector<int32>& arr) {
	size_t S = arr.size();
	int32 value;
	const auto& skNode = node[c4::to_csubstr(nodeName)];
	if (!skNode.is_seq()) {
		if (!this->asInt32(node, nodeName, value))
			return false;

		for (size_t i = 0; i < S; i++)
			arr[i] = value;
	} else {
		uint16 max_level = 0;

		for (const auto& it : skNode) {
			uint16 skill_lv;

			if (!this->asUInt16(it, "Level", skill_lv))
				continue;

			if (skill_lv > MAX_SKILL_LEVEL) {
				this->invalidWarning(it["Level"], "%s Level exceeds the maximum skill level of %d, skipping.\n", nodeName.c_str(), MAX_SKILL_LEVEL);
				return false;
			}

			if (!this->asInt32(it, subNodeName, value))
				continue;

			arr[skill_lv - 1] = value;
			max_level = max(max_level, skill_lv);
		}

		size_t i = max_level, j;

		// Check for linear change with increasing steps until we reach half of the data acquired.
		for (size_t step = 1; step <= i / 2; step++) {
			int32 diff = arr[i - 1] - arr[i - step - 1];

			for (j = i - 1; j >= step; j--) {
				if ((arr[j] - arr[j - step]) != diff)
					break;
			}

			if (j >= step) // No match, try next step.
				continue;

			for (; i < MAX_SKILL_LEVEL; i++) { // Apply linear increase
				arr[i] = arr[i - step] + diff;

				if (arr[i] < 1 && arr[i - 1] >= 0) { // Check if we have switched from + to -, cap the decrease to 0 in said cases.
					arr[i] = 1;
					diff = 0;
					step = 1;
				}
			}

			return true;
		}

		// Unable to determine linear trend, fill remaining array values with last value
		for (; i < S; i++)
			arr[i] = arr[max_level - 1];
	}

	return true;
}

// From common/socket.hpp.
enum chrif_req_op {
	CHRIF_OP_LOGIN_BLOCK = 1, CHRIF_OP_LOGIN_BAN, CHRIF_OP_LOGIN_UNBLOCK, CHRIF_OP_LOGIN_UNBAN, CHRIF_OP_LOGIN_CHANGESEX,
	CHRIF_OP_LOGIN_VIP, CHRIF_OP_BAN, CHRIF_OP_UNBAN, CHRIF_OP_CHANGECHARSEX,
};
enum DBOptions { DB_OPT_BASE = 0, DB_OPT_DUP_KEY = 1, DB_OPT_RELEASE_KEY = 2, DB_OPT_RELEASE_DATA = 4 };
// Lists by number, which rAthena keeps in a library of its own.
struct DBMap {
	std::unordered_map<int64, void*> data;
	std::unordered_map<std::string, void*> texts;
	// Whether "A" and "a" are the same.
	bool folds;
	int32 foreach(DBMap* db, DBApply func, ...);
	bool remove(DBMap* db, int64 key, void** out);
	bool put(DBMap* db, int64 key, void* value, void** out);
	void* ensure(DBMap* db, int64 key, DBCreateData create, ...);
	int32 clear(DBMap* db, DBApply func, ...);
	int32 size(DBMap* db) { return db->data.size(); }
	int32 destroy(DBMap* db, DBApply func, ...) { return 0; }
};
bool DBMap::put(DBMap* db, int64 key, void* value, void** out) {
	bool there = db->remove(db, key, out);
	db->data[key] = value;
	return there;
}
void* DBMap::ensure(DBMap* db, int64 key, DBCreateData create, ...) {
	auto it = db->data.find(key);
	if (it != db->data.end())
		return it->second;
	va_list ap;
	va_start(ap, create);
	void* made = create(key, ap);
	va_end(ap);
	db->data[key] = made;
	return made;
}
int32 DBMap::clear(DBMap* db, DBApply func, ...) {
	std::vector<void*> all;
	for (const auto& entry : db->data)
		all.push_back(entry.second);
	db->data.clear();
	va_list ap;
	va_start(ap, func);
	for (void* value : all)
		func(0, value, ap);
	va_end(ap);
	return 0;
}
bool DBMap::remove(DBMap* db, int64 key, void** out) {
	auto it = db->data.find(key);
	if (it == db->data.end())
		return false;
	*out = it->second;
	db->data.erase(key);
	return true;
}
struct DBIterator {
	std::vector<void*> list;
	int32 at;
};
enum { SQL_NO_DATA = 100 };
DBMap* idb_alloc(int32 options) { return new DBMap(); }
DBMap* uidb_alloc(int32 options) { return new DBMap(); }
DBMap* i64db_alloc(int32 options) { return new DBMap(); }
void* i64db_get(DBMap* db, int64 key) {
	if (db == nullptr)
		return nullptr;
	auto it = db->data.find(key);
	return it == db->data.end() ? nullptr : it->second;
}
void* idb_get(DBMap* db, int64 key) { return i64db_get(db, key); }
void* uidb_get(DBMap* db, int64 key) { return i64db_get(db, key); }
int64 i64db_i64get(DBMap* db, int64 key) {
	auto it = db->data.find(key);
	return it == db->data.end() ? 0 : it->second;
}
void i64db_put(DBMap* db, int64 key, void* value) { db->data[key] = value; }
void i64db_i64put(DBMap* db, int64 key, int64 value) { db->data[key] = value; }
void idb_put(DBMap* db, int64 key, void* value) { db->data[key] = value; }
void uidb_put(DBMap* db, int64 key, void* value) { db->data[key] = value; }
bool idb_exists(DBMap* db, int64 key) { return db != nullptr && db->data.find(key) != db->data.end(); }
int32 i64db_remove(DBMap* db, int64 key) { db->data.erase(key); return 0; }
int32 idb_remove(DBMap* db, int64 key) { db->data.erase(key); return 0; }
int32 uidb_remove(DBMap* db, int64 key) { db->data.erase(key); return 0; }
void db_clear(DBMap* db) { db->data.clear(); }
void db_destroy(DBMap* db) { }
int32 db_size(DBMap* db) { return db->data.size(); }
#define db_data2ptr(data) (data)
#define db_ptr2data(data) (data)
#define db_i642key(key) (key)
#define db_i2key(key) (key)
DBIterator* db_iterator(DBMap* db) {
	DBIterator* it = new DBIterator();
	for (const auto& entry : db->data)
		it->list.push_back(entry.second);
	for (const auto& entry : db->texts)
		it->list.push_back(entry.second);
	// The first `next` gives the first entry, as with rAthena's own.
	it->at = -1;
	return it;
}
bool dbi_exists(DBIterator* it) { return it->at >= 0 && it->at < (int32)it->list.size(); }
void* dbi_first(DBIterator* it) {
	it->at = 0;
	return it->list.empty() ? nullptr : it->list[0];
}
void* dbi_next(DBIterator* it) {
	it->at++;
	return it->at < (int32)it->list.size() ? it->list[it->at] : nullptr;
}
void dbi_destroy(DBIterator* it) { }

// What the server calls.
// `+2d3h5mn` as seconds, with months and years of a fixed length.
double solve_time(char* text) {
	double total = 0;
	while (text[0] != '\0') {
		int32 value = atoi(text);
		if (text[0] == '-' || text[0] == '+')
			text++;
		while (text[0] >= '0' && text[0] <= '9')
			text++;
		if (text[0] == 's')
			total += value;
		else if (text[0] == 'n' || (text[0] == 'm' && text[1] == 'n'))
			total += value * 60;
		else if (text[0] == 'h')
			total += value * 3600;
		else if (text[0] == 'd' || text[0] == 'j')
			total += value * 86400;
		else if (text[0] == 'm')
			total += value * 2592000;
		else if (text[0] == 'y' || text[0] == 'a')
			total += value * 31536000;
		if (text[0] == 'm' && text[1] == 'n')
			text++;
		if (text[0] != '\0')
			text++;
	}
	return total;
}
// Linked lists, the newest entry first.
struct linkdb_node { struct linkdb_node* next; struct linkdb_node* prev; void* key; void* data; };
void linkdb_insert(struct linkdb_node** head, void* key, void* data) {
	struct linkdb_node* node = new linkdb_node();
	node->key = key;
	node->data = data;
	node->next = *head;
	if (node->next != nullptr)
		node->next->prev = node;
	*head = node;
}
struct linkdb_node* host_link(struct linkdb_node** head, void* key) {
	struct linkdb_node* node = *head;
	while (node != nullptr && node->key != key)
		node = node->next;
	return node;
}
void* linkdb_search(struct linkdb_node** head, void* key) {
	struct linkdb_node* node = host_link(head, key);
	return node != nullptr ? node->data : nullptr;
}
void linkdb_replace(struct linkdb_node** head, void* key, void* data) {
	struct linkdb_node* node = host_link(head, key);
	if (node != nullptr)
		node->data = data;
	else
		linkdb_insert(head, key, data);
}
void* linkdb_erase(struct linkdb_node** head, void* key) {
	struct linkdb_node* node = host_link(head, key);
	if (node == nullptr)
		return nullptr;
	if (node->prev != nullptr)
		node->prev->next = node->next;
	else
		*head = node->next;
	if (node->next != nullptr)
		node->next->prev = node->prev;
	return node->data;
}
void linkdb_final(struct linkdb_node** head) { *head = nullptr; }
const char* mapindex_getmapname_ext(const char* name, char* output) {
	static char buf[MAP_NAME_LENGTH_EXT];
	char* dest = (output != nullptr) ? output : buf;
	snprintf(dest, MAP_NAME_LENGTH_EXT, "%s.gat", name);
	return dest;
}
bool host_npc_near(int32 x, int32 y, int32 range);
// Whether a cell of a skill has nothing to do now: engine.rs.
bool host_ground_idle(skill_unit* unit, t_tick tick);
// Whether a skill leaves somebody alone now, and until when it does.
bool host_ground_spares(skill_unit* unit, block_list* target, t_tick tick);
void host_ground_spare(skill_unit* unit, block_list* target, t_tick until);
bool npc_isnear(block_list* bl) {
	int32 range = battle_config.min_npc_vendchat_distance;
	return range > 0 && host_npc_near(bl->x, bl->y, range);
}
// The item whose script runs.
void host_item(int32 index) { current_equip_item_index = index; }
int32 host_map;
// Those who were away for too long lose what the clan's steward gave them.
void host_clan_removed(map_session_data* sd) {
	clan_member_leave(*sd, sd->status.clan_id, sd->status.account_id, sd->status.char_id);
	status_change_end(sd, SC_SWORDCLAN);
	status_change_end(sd, SC_ARCWANDCLAN);
	status_change_end(sd, SC_GOLDENMACECLAN);
	status_change_end(sd, SC_CROSSBOWCLAN);
}
void host_channels();
// The original asks whether these are there, no more.
void host_make_real(struct map_data* data) {
	if (data->cell == nullptr)
		data->cell = new mapcell();
	if (data->block == nullptr)
		data->block = new block_list();
}
void host_start(struct map_data* data) {
	iwall_db = strdb_alloc(DB_OPT_RELEASE_DATA, 2 * NAME_LENGTH + 2 + 1);
	host_make_real(data);
	host_map = data->m;
	data->initMapFlags();
	// The clock starts at 0, which is not when the last check was.
	data->last_macrocheck = -INT_MAX;
	// Percent of the usual experience.
	data->setMapFlag(MF_BEXP, 100);
	data->setMapFlag(MF_JEXP, 100);
	bossid_db = idb_alloc(0);
	skillunit_db = idb_alloc(0);
	skillusave_db = idb_alloc(0);
	bowling_db = idb_alloc(0);
	itemcd_db = idb_alloc(0);
	party_db = idb_alloc(0);
	party_booking_db = idb_alloc(0);
	guild_expcache_db = idb_alloc(0);
	guild_infoevent_db = idb_alloc(0);
	vending_db = idb_alloc(0);
	vending_autotrader_db = idb_alloc(0);
	buyingstore_db = idb_alloc(0);
	buyingstore_autotrader_db = idb_alloc(0);
	clan_db = idb_alloc(0);
	autobonus_db = strdb_alloc(0, 0);
	host_channels();
	natural_heal_prev_tick = gettick();
	fake_nd = &fake_npc;
	for (int32 i = 0; i < ARRAYLENGTH(hom_viewdb); i++)
		hom_viewdb[i].look[LOOK_BASE] = HM_CLASS_BASE + i;
	char_fd = HOST_HUB;
}
void host_other_map(struct map_data* data) {
	data->initMapFlags();
	host_make_real(data);
}
// The hub stands behind this connection.
#define HOST_HUB 0x7fffffff
int32 CheckForCharServer(void) { return 0; }
int32 chrif_isconnected(void) { return 1; }
map_session_data* inter_search_sd(uint32 account_id, uint32 char_id) { return map_id2sd(account_id); }
// Writes a player, together with all else that this call writes.
void host_save_player(map_session_data* sd);
// Writes a record that the hub keeps too.
void host_record(const char* kind, int32 id, void* data);
// Runs a rule on every map.
void host_everywhere(const char* rule, int32 a, int32 b, int32 c, int32 d, const char* text);
// The original turns its list back into bytes, which cannot be done here.
void clif_parse_PurchaseReq2(int32 fd, map_session_data* sd) {
	vending_purchasereq(sd, RFIFOL(fd, 4), RFIFOL(fd, 8), RFIFOP(fd, 12), (RFIFOW(fd, 2) - 12) / 4);
	sd->vended_id = 0;
}
// The original points into the middle of its list.
static void clif_parse_SearchStoreInfo(int32 fd, map_session_data* sd) {
	const PACKET_CZ_SEARCH_STORE_INFO* p = reinterpret_cast<PACKET_CZ_SEARCH_STORE_INFO*>(RFIFOP(fd, 0));
	int32 count = (p->packetLength - sizeof(*p)) / sizeof(PACKET_CZ_SEARCH_STORE_INFO_item);
	if (count != p->itemsCount + p->cardsCount || p->maxPrice > battle_config.vending_max_value)
		return;
	std::vector<PACKET_CZ_SEARCH_STORE_INFO_item> cards;
	for (int32 i = p->itemsCount; i < count; i++)
		cards.push_back(p->items[i]);
	searchstore_query(*sd, static_cast<e_searchstore_searchtype>(p->searchType), p->minPrice, p->maxPrice, p->items, p->itemsCount, cards, p->cardsCount);
}
int32 chrif_save(map_session_data* sd, int32 flag) {
	if (sd == nullptr)
		return -1;
	if (sd->state.storage_flag == 2)
		storage_guild_storagesave(sd->status.account_id, sd->status.guild_id, flag);
	if (flag & CSAVE_QUITTING)
		sd->state.storage_flag = 0;
	if (sd->status.pet_id > 0 && sd->pd)
		intif_save_petdata(sd->status.account_id, &sd->pd->pet);
	if (hom_is_active(sd->hd))
		hom_save(sd->hd);
	if (sd->md && mercenary_get_lifetime(sd->md) > 0)
		mercenary_save(sd->md);
	if (sd->ed && elemental_get_lifetime(sd->ed) > 0)
		elemental_save(sd->ed);
	if (sd->achievement_data.save)
		intif_achievement_save(sd);
	host_save_player(sd);
	return 0;
}
bool intif_storage_save(const map_session_data* sd, const s_storage* stor) {
	// rAthena waits until the goods have a number in the database. Here they
	// need none, so a merchant does not wait.
	if (stor->type == TABLE_CART && sd->state.pending_vending_ui) {
		sd->state.pending_vending_ui = false;
		clif_openvendingreq(*sd, sd->vend_skill_lv + 2);
	}
	return true;
}
bool intif_storage_request(const map_session_data* sd, enum storage_type type, uint8 stor_id, uint8 mode) { return false; }
int32 intif_saveregistry(map_session_data* sd) { return 0; }
// Who moved what since the storage was written the last time.
std::unordered_map<int32, std::vector<struct guild_log_entry>> host_guild_moves;
void host_send_moves(int32 guild_id) {
	const std::vector<struct guild_log_entry>& moves = host_guild_moves[guild_id];
	if (!moves.empty()) {
		int32 size = sizeof(struct guild_log_entry);
		WFIFOHEAD(char_fd, 8 + moves.size() * size);
		WFIFOW(char_fd, 0) = 0x3f03;
		WFIFOW(char_fd, 2) = 8 + moves.size() * size;
		WFIFOL(char_fd, 4) = guild_id;
		for (int32 i = 0; i < moves.size(); i++)
			memcpy(WFIFOP(char_fd, 8 + i * size), &moves[i], size);
		WFIFOSET(char_fd, WFIFOW(char_fd, 2));
	}
	host_guild_moves.erase(guild_id);
}
bool intif_send_guild_storage(uint32 account_id, struct s_storage* gstor) {
	host_record("guild_storage", gstor->id, gstor);
	host_send_moves(gstor->id);
	gstor->dirty = false;
	return true;
}
// Whoever opens the storage next gets it from the hub.
void host_storage_closed(int32 guild_id, int32 account_id) {
	if (guild_id == 0)
		return;
	guild_storage_db.erase(guild_id);
	WFIFOHEAD(char_fd, 10);
	WFIFOW(char_fd, 0) = 0x3f01;
	WFIFOL(char_fd, 2) = guild_id;
	WFIFOL(char_fd, 6) = account_id;
	WFIFOSET(char_fd, 10);
}
// What lies in an open guild storage is written with the player, and so is the
// shop of one who trades without a client.
void host_save_storage(map_session_data* sd) {
	if (sd->state.autotrade)
		host_note_trade(sd);
	if (sd->state.storage_flag == 2)
		storage_guild_storagesave(sd->status.account_id, sd->status.guild_id, 0);
}
void storage_guild_log(map_session_data* sd, struct item* item, int16 amount) {
	struct guild_log_entry entry;
	memset(&entry, 0, sizeof(entry));
	memcpy(&entry.item, item, sizeof(struct item));
	entry.amount = amount;
	safestrncpy(entry.name, sd->status.name, NAME_LENGTH);
	time_t now = time(nullptr);
	strftime(entry.time, NAME_LENGTH, "%Y-%m-%d %H:%M:%S", localtime(&now));
	host_guild_moves[sd->status.guild_id].push_back(entry);
	if (host_guild_moves[sd->status.guild_id].size() >= 100)
		host_send_moves(sd->status.guild_id);
}
// The hub answers, so the script cannot know yet whether there is something.
enum e_guild_storage_log storage_guild_log_read(map_session_data* sd) {
	if (sd->status.guild_id <= 0)
		return GUILDSTORAGE_LOG_FAILED;
	WFIFOHEAD(char_fd, 10);
	WFIFOW(char_fd, 0) = 0x3f04;
	WFIFOL(char_fd, 2) = sd->status.account_id;
	WFIFOL(char_fd, 6) = sd->status.guild_id;
	WFIFOSET(char_fd, 10);
	return GUILDSTORAGE_LOG_FINAL_SUCCESS;
}
void host_show_moves() {
	map_session_data* sd = map_id2sd(RFIFOL(char_fd, 4));
	if (sd == nullptr)
		return;
	int32 size = sizeof(struct guild_log_entry);
	int32 count = (RFIFOW(char_fd, 2) - 8) / size;
	std::vector<struct guild_log_entry> log;
	for (int32 i = 0; i < count; i++) {
		const struct guild_log_entry* entry = (struct guild_log_entry*)RFIFOP(char_fd, 8 + i * size);
		log.push_back(*entry);
	}
	clif_guild_storage_log(*sd, log, count > 0 ? GUILDSTORAGE_LOG_FINAL_SUCCESS : GUILDSTORAGE_LOG_EMPTY);
}
int32 intif_wis_message(map_session_data* sd, char* nick, char* mes, size_t mes_len) {
	int32 headersize = 8 + 2 * NAME_LENGTH;
	WFIFOHEAD(char_fd, mes_len + headersize);
	WFIFOW(char_fd, 0) = 0x3001;
	WFIFOW(char_fd, 2) = mes_len + headersize;
	WFIFOL(char_fd, 4) = pc_get_group_level(sd);
	safestrncpy(WFIFOCP(char_fd, 8), sd->status.name, NAME_LENGTH);
	safestrncpy(WFIFOCP(char_fd, 8 + NAME_LENGTH), nick, NAME_LENGTH);
	safestrncpy(WFIFOCP(char_fd, 8 + 2 * NAME_LENGTH), mes, mes_len);
	WFIFOSET(char_fd, WFIFOW(char_fd, 2));
	return 1;
}
// Whoever leaves a guild has to leave its items too. The original puts them
// into the storage of the guild, which may be open on another map or may not
// have been read yet, so the hub does it.
enum { BOUND_GONE = 0, BOUND_HERE = 1, BOUND_MISSED = 2 };
void host_take_bound(map_session_data* sd, uint32 char_id, int32 guild_id, int32 without) {
	int32 list[MAX_INVENTORY];
	int32 count = sd != nullptr ? pc_bound_chk(sd, BOUND_GUILD, list) : 0;
	if (sd != nullptr && count == 0)
		return;
	if (sd != nullptr && sd->state.trading)
		trade_tradecancel(sd);
	if (sd != nullptr && sd->state.storage_flag == 2)
		storage_guild_storageclose(sd);
	WFIFOHEAD(char_fd, 16 + sizeof(struct item) * MAX_INVENTORY);
	WFIFOW(char_fd, 0) = 0x3f09;
	WFIFOW(char_fd, 2) = 16 + sizeof(struct item) * count;
	WFIFOL(char_fd, 4) = guild_id;
	WFIFOL(char_fd, 8) = char_id;
	WFIFOL(char_fd, 12) = sd != nullptr ? BOUND_HERE : without;
	for (int32 i = 0; i < count; i++) {
		struct item item;
		memcpy(&item, &sd->inventory.u.items_inventory[list[i]], sizeof(struct item));
		item.equip = 0;
		memcpy(WFIFOP(char_fd, 16 + sizeof(struct item) * i), &item, sizeof(struct item));
	}
	WFIFOSET(char_fd, WFIFOW(char_fd, 2));
	for (int32 i = 0; i < count; i++)
		pc_delitem(sd, list[i], sd->inventory.u.items_inventory[list[i]].amount, 0, 4, LOG_TYPE_GSTORAGE);
	if (sd != nullptr)
		host_save_player(sd);
}
void guild_retrieveitembound(uint32 char_id, uint32 account_id, int32 guild_id) {
	host_take_bound(map_charid2sd(char_id), char_id, guild_id, BOUND_GONE);
}
// What was in a letter. What the player cannot take, or all of it if they are
// not here any more, goes back into the letter.
int32 intif_parse_Mail_getattach(int32 fd) {
	int32 mail_id = RFIFOL(fd, 8), zeny = RFIFOL(fd, 12), i;
	struct item item[MAIL_MAX_ITEM];
	memcpy(item, RFIFOP(fd, 16), sizeof(struct item) * MAIL_MAX_ITEM);
	map_session_data* sd = map_charid2sd(RFIFOL(fd, 4));
	if (sd != nullptr) {
		ARR_FIND(0, MAIL_MAX_INBOX, i, sd->mail.inbox.msg[i].id == mail_id);
		if (i < MAIL_MAX_INBOX) {
			mail_getattachment(sd, &sd->mail.inbox.msg[i], zeny, item);
			zeny = 0;
		}
	}
	int32 left = 0;
	WFIFOHEAD(char_fd, 12 + sizeof(struct item) * MAIL_MAX_ITEM);
	for (int32 k = 0; k < MAIL_MAX_ITEM; k++) {
		if (item[k].nameid > 0 && item[k].amount > 0)
			memcpy(WFIFOP(char_fd, 12 + sizeof(struct item) * left++), &item[k], sizeof(struct item));
	}
	WFIFOW(char_fd, 0) = 0x3f08;
	WFIFOW(char_fd, 2) = 12 + sizeof(struct item) * left;
	WFIFOL(char_fd, 4) = mail_id;
	WFIFOL(char_fd, 8) = zeny;
	WFIFOSET(char_fd, WFIFOW(char_fd, 2));
	return 1;
}
// Auctions
// The hub returns the fee too if there cannot be an auction.
int32 intif_Auction_register(struct auction_data* auction) {
	int32 len = sizeof(struct auction_data) + 4;
	auction->timestamp = auction->hours * battle_config.auction_feeperhour;
	WFIFOHEAD(char_fd, len);
	WFIFOW(char_fd, 0) = 0x3051;
	WFIFOW(char_fd, 2) = len;
	memcpy(WFIFOP(char_fd, 4), auction, sizeof(struct auction_data));
	WFIFOSET(char_fd, len);
	return 1;
}
// The place in the inventory can hold something else by now than what the
// player showed, and negative prices made zeny.
void clif_parse_Auction_register(int32 fd, map_session_data* sd) {
	const PACKET_CZ_AUCTION_ADD* p = reinterpret_cast<PACKET_CZ_AUCTION_ADD*>(RFIFOP(fd, 0));
	int32 price = p->now_money, most = p->max_money, idx = sd->auction.index;
	if (!battle_config.feature_auction || sd->auction.amount < 1)
		return;
	struct item* item = &sd->inventory.u.items_inventory[idx];
	std::shared_ptr<item_data> id = item_db.find(item->nameid);
	if (price < 0 || most <= 0 || sd->state.trading || sd->state.vending || sd->state.buyingstore || sd->state.storage_flag
		|| id == nullptr || item->equip != 0 || item->equipSwitch != 0 || item->expire_time || !item->identify
		|| !(id->type == IT_ARMOR || id->type == IT_PETARMOR || id->type == IT_WEAPON || id->type == IT_CARD || id->type == IT_ETC || id->type == IT_SHADOWGEAR)
		|| !pc_can_give_items(sd) || !itemdb_canauction(item, pc_get_group_level(sd))) {
		clif_parse_Auction_cancelreg(fd, sd);
		clif_Auction_message(fd, 2);
		return;
	}
	original_clif_parse_Auction_register(fd, sd);
	host_save_player(sd);
}
void clif_parse_Auction_bid(int32 fd, map_session_data* sd) {
	const PACKET_CZ_AUCTION_BUY* p = reinterpret_cast<PACKET_CZ_AUCTION_BUY*>(RFIFOP(fd, 0));
	int32 bid = p->money;
	if (!battle_config.feature_auction || bid <= 0 || sd->state.trading || sd->state.vending || sd->state.buyingstore) {
		clif_Auction_message(fd, 0);
		return;
	}
	original_clif_parse_Auction_bid(fd, sd);
	host_save_player(sd);
}
// What an auction, a bid or a shop on another map took and did not need, or
// what a deal with such a shop brings.
void host_given_back(int32 fd) {
	int32 number = RFIFOL(fd, 8), zeny = RFIFOL(fd, 12), result = RFIFOL(fd, 16), kind = RFIFOL(fd, 20);
	map_session_data* sd = map_charid2sd(RFIFOL(fd, 4));
	std::vector<struct item> items;
	std::vector<struct item> left;
	for (int32 at = 24; at + sizeof(struct item) <= RFIFOW(fd, 2); at += sizeof(struct item)) {
		struct item item;
		memcpy(&item, RFIFOP(fd, at), sizeof(struct item));
		items.push_back(item);
	}
	e_log_pick_type type = kind == HOST_DEAL_BUY ? LOG_TYPE_VENDING : kind == HOST_DEAL_SELL ? LOG_TYPE_BUYING_STORE : LOG_TYPE_AUCTION;
	if (sd != nullptr && kind == HOST_BACK_AUCTION)
		clif_Auction_message(sd->fd, result);
	else if (sd != nullptr && !result && kind == HOST_DEAL_BUY)
		clif_buyvending(*sd, 0, 0, PURCHASEMC_STORE_INCORRECT);
	else if (sd != nullptr && !result)
		clif_buyingstore_trade_failed_seller(sd, BUYINGSTORE_TRADE_SELLER_FAILED, 0);
	if (sd != nullptr && result > 0 && kind == HOST_DEAL_BUY)
		achievement_update_objective(sd, AG_SPEND_ZENY, 1, result);
	for (struct item& item : items) {
		if (sd == nullptr || pc_additem(sd, &item, item.amount, type) != ADDITEM_SUCCESS)
			left.push_back(item);
	}
	if (sd != nullptr) {
		if (zeny > 0 && zeny <= MAX_ZENY - sd->status.zeny && pc_getzeny(sd, zeny, type) == 0)
			zeny = 0;
		host_save_player(sd);
	}
	int32 size = 12 + left.size() * sizeof(struct item);
	WFIFOHEAD(char_fd, size);
	WFIFOW(char_fd, 0) = 0x3f08;
	WFIFOW(char_fd, 2) = size;
	WFIFOL(char_fd, 4) = number;
	WFIFOL(char_fd, 8) = zeny;
	for (int32 i = 0; i < left.size(); i++)
		memcpy(WFIFOP(char_fd, 12 + i * sizeof(struct item)), &left[i], sizeof(struct item));
	WFIFOSET(char_fd, size);
	if (sd != nullptr && kind == HOST_BACK_AUCTION && result == 1) {
		clif_parse_Auction_cancelreg(sd->fd, sd);
		intif_Auction_requestlist(sd->status.char_id, 7, 0, "", 1);
	}
}
// An answer or news from the hub, which is in packet_in.
void host_hub() {
	map_session_data* sd;
	switch (RFIFOW(char_fd, 0)) {
		case 0x2b09: map_addnickdb(RFIFOL(char_fd, 2), RFIFOCP(char_fd, 6)); break;
		case 0x2b1b: chrif_recvfamelist(char_fd); break;
		case 0x3f04: host_show_moves(); break;
		case 0x3f02:
			sd = map_id2sd(RFIFOL(char_fd, 2));
			if (sd != nullptr)
				clif_friendslist_toggle_sub(sd, RFIFOL(char_fd, 6), RFIFOL(char_fd, 10), RFIFOB(char_fd, 14));
			break;
		case 0x3f07:
			sd = map_id2sd(RFIFOL(char_fd, 2));
			if (sd != nullptr && sd->status.char_id == RFIFOL(char_fd, 6))
				host_clan_removed(sd);
			break;
		case 0x3f0a: host_take_bound(map_charid2sd(RFIFOL(char_fd, 2)), RFIFOL(char_fd, 2), RFIFOL(char_fd, 6), BOUND_MISSED); break;
		case 0x3f0b: host_given_back(char_fd); break;
		case 0x3f10: host_told(); break;
		case 0x3f11: host_untold(); break;
		case 0x3f12: host_deal_here(char_fd); break;
		case 0x3818:
			sd = map_id2sd(RFIFOL(char_fd, 4));
			if (sd != nullptr && RFIFOL(char_fd, 8) == 0)
				clif_displaymessage(sd->fd, "Someone else is using the guild storage.");
			else if (sd == nullptr)
				host_storage_closed(RFIFOL(char_fd, 8), RFIFOL(char_fd, 4));
			else {
				struct s_storage* gstor = guild2storage(sd->status.guild_id);
				if (gstor != nullptr && !gstor->status && !gstor->dirty) {
					memset(&gstor->u, 0, sizeof(gstor->u));
					gstor->max_amount = RFIFOW(char_fd, 12);
					gstor->amount = RFIFOW(char_fd, 14);
					for (int32 i = 0; i < gstor->amount; i++)
						memcpy(&gstor->u.items_guild[i], RFIFOP(char_fd, 16 + i * sizeof(struct item)), sizeof(struct item));
					if (gstor->max_amount > 0)
						storage_guild_storageopen(sd);
				}
			}
			break;
		default: intif_parse(char_fd);
	}
}
// The next map gets these; they are not written to the database.
struct host_session {
	int32 spiritball, spiritcharm, spiritcharm_type, soulball, servantball, abyssball;
	int32 potion_success_counter, disguise, guildspy, partyspy, clanspy, fontcolor;
	int32 killerrid, killedrid, killedgid, friend_req;
	int32 setlook_head_top, setlook_head_mid, setlook_head_bottom, setlook_robe;
	int32 previous_map, instance_id;
	int64 canuseitem, cantalk, canskill, cansendmail;
	time_t expiration_time;
	char fakename[NAME_LENGTH];
	std::vector<std::string> ignored;
	std::vector<std::string> channels;
	char spoken_channel[CHAN_NAME_LENGTH];
	std::vector<uint32> delayed_items;
	std::vector<int64> delays;
	std::vector<struct achievement> achievements;
	std::vector<struct quest> quests;
};
void host_pack(map_session_data* sd, struct host_session* to) {
	t_tick tick = gettick();
	to->spiritball = sd->spiritball;
	to->spiritcharm = sd->spiritcharm;
	to->spiritcharm_type = sd->spiritcharm_type;
	to->soulball = sd->soulball;
	to->servantball = sd->servantball;
	to->abyssball = sd->abyssball;
	to->potion_success_counter = sd->potion_success_counter;
	to->disguise = sd->disguise;
	to->guildspy = sd->guildspy;
	to->partyspy = sd->partyspy;
	to->clanspy = sd->clanspy;
	to->fontcolor = sd->fontcolor;
	to->killerrid = sd->killerrid;
	to->killedrid = sd->killedrid;
	to->killedgid = sd->killedgid;
	to->setlook_head_top = sd->setlook_head_top;
	to->setlook_head_mid = sd->setlook_head_mid;
	to->setlook_head_bottom = sd->setlook_head_bottom;
	to->setlook_robe = sd->setlook_robe;
	to->previous_map = sd->m;
	to->canuseitem = sd->canuseitem_tick - tick;
	to->cantalk = sd->cantalk_tick - tick;
	to->canskill = sd->canskill_tick - tick;
	to->cansendmail = sd->cansendmail_tick - tick;
	to->expiration_time = sd->expiration_time;
	safestrncpy(to->fakename, sd->fakename, NAME_LENGTH);
	for (int32 i = 0; i < MAX_IGNORE_LIST && sd->ignore[i].name[0] != '\0'; i++)
		to->ignored.push_back(sd->ignore[i].name);
	for (int32 i = 0; i < sd->channel_count; i++) {
		if (sd->channels[i]->type == CHAN_TYPE_PUBLIC || sd->channels[i]->type == CHAN_TYPE_PRIVATE)
			to->channels.push_back(sd->channels[i]->name);
	}
	if (sd->gcbind != nullptr)
		safestrncpy(to->spoken_channel, sd->gcbind->name, CHAN_NAME_LENGTH);
	for (int32 i = 0; i < MAX_ITEMDELAYS; i++) {
		if (sd->item_delay[i].nameid != 0 && sd->item_delay[i].tick > tick) {
			to->delayed_items.push_back(sd->item_delay[i].nameid);
			to->delays.push_back(sd->item_delay[i].tick - tick);
		}
	}
	for (int32 i = 0; i < sd->achievement_data.count; i++)
		to->achievements.push_back(sd->achievement_data.achievements[i]);
}
void host_unpack(map_session_data* sd, struct host_session* from) {
	t_tick tick = gettick();
	int32 time = skill_get_time(MO_CALLSPIRITS, 1);
	for (int32 i = 0; i < from->spiritball && i < MAX_SPIRITBALL; i++) {
		sd->spirit_timer[i] = add_timer(tick + time, pc_spiritball_timer, sd->id, 0);
		sd->spiritball++;
	}
	sd->spiritball_old = sd->spiritball;
	time = skill_get_time(KO_HYOUHU_HUBUKI, 1);
	for (int32 i = 0; i < from->spiritcharm && i < MAX_SPIRITCHARM; i++) {
		sd->spiritcharm_timer[i] = add_timer(tick + time, pc_spiritcharm_timer, sd->id, 0);
		sd->spiritcharm++;
	}
	sd->spiritcharm_type = from->spiritcharm_type;
	sd->soulball = from->soulball;
	sd->servantball = from->servantball;
	sd->abyssball = from->abyssball;
	sd->potion_success_counter = from->potion_success_counter;
	sd->disguise = from->disguise;
	sd->guildspy = from->guildspy;
	sd->partyspy = from->partyspy;
	sd->clanspy = from->clanspy;
	sd->fontcolor = from->fontcolor;
	sd->killerrid = from->killerrid;
	sd->killedrid = from->killedrid;
	sd->killedgid = from->killedgid;
	sd->setlook_head_top = from->setlook_head_top;
	sd->setlook_head_mid = from->setlook_head_mid;
	sd->setlook_head_bottom = from->setlook_head_bottom;
	sd->setlook_robe = from->setlook_robe;
	sd->canuseitem_tick = tick + from->canuseitem;
	sd->cantalk_tick = tick + from->cantalk;
	sd->canskill_tick = tick + from->canskill;
	sd->cansendmail_tick = tick + from->cansendmail;
	sd->expiration_time = from->expiration_time;
	safestrncpy(sd->fakename, from->fakename, NAME_LENGTH);
	for (int32 i = 0; i < from->ignored.size() && i < MAX_IGNORE_LIST; i++)
		safestrncpy(sd->ignore[i].name, from->ignored[i].c_str(), NAME_LENGTH);
	for (int32 i = 0; i < from->channels.size(); i++) {
		struct Channel* channel = (struct Channel*)strdb_get(channel_db, from->channels[i].c_str());
		if (channel != nullptr && channel_haspc(channel, sd) != 1) {
			// Nobody has to hear of it.
			sd->stealth = true;
			channel_join(channel, sd);
			sd->stealth = false;
		}
	}
	if (from->spoken_channel[0] != '\0')
		sd->gcbind = (struct Channel*)strdb_get(channel_db, from->spoken_channel);
	for (int32 i = 0; i < from->delays.size() && i < MAX_ITEMDELAYS; i++) {
		sd->item_delay[i].nameid = from->delayed_items[i];
		sd->item_delay[i].tick = tick + from->delays[i];
	}
	int32 count = from->achievements.size();
	if (count > 0) {
		sd->achievement_data.achievements = (struct achievement*)aCalloc(count, sizeof(struct achievement));
		sd->achievement_data.count = count;
		sd->achievement_data.incompleteCount = 0;
		for (int32 i = 0; i < count; i++) {
			memcpy(&sd->achievement_data.achievements[i], &from->achievements[i], sizeof(struct achievement));
			if (from->achievements[i].completed == 0)
				sd->achievement_data.incompleteCount++;
		}
		achievement_level(sd, false);
		achievement_get_titles(sd->status.char_id);
	}
	// The settings came with `state`; what the player was doing did not.
	auto& state = sd->state;
	state.active = 1;
	state.pmap = from->previous_map;
	state.menu_or_input = 0;
	state.storage_flag = 0;
	state.trading = 0;
	state.deal_locked = 0;
	state.using_fake_npc = 0;
	state.vending = 0;
	state.buyingstore = 0;
	state.prevend = 0;
	state.callshop = 0;
	state.banking = 0;
	state.hpmeter_visible = 0;
	state.debug_remove_map = 0;
	state.rewarp = 0;
	state.hold_recalc = false;
	state.pending_vending_ui = false;
	state.workinprogress = 0;
	state.mail_writing = false;
	state.cashshop_open = false;
	state.sale_open = false;
	state.stylist_open = false;
	state.barter_open = false;
	state.barter_extended_open = false;
	state.enchantgrade_open = false;
	state.refineui_open = false;
	state.roulette_open = false;
}
// Bonuses with a time limit, which outlive a logout.
struct host_bonuses { std::vector<struct bonus_script_data> list; };
void host_pack_bonuses(map_session_data* sd, struct host_bonuses* to) {
	for (struct linkdb_node* node = sd->bonus_script.head; node != nullptr; node = node->next) {
		struct s_bonus_script_entry* entry = (struct s_bonus_script_entry*)node->data;
		const struct TimerData* timer = get_timer(entry->tid);
		if (timer == nullptr || timer->tick <= gettick())
			continue;
		struct bonus_script_data bonus;
		memset(&bonus, 0, sizeof(struct bonus_script_data));
		safestrncpy(bonus.script_str, StringBuf_Value(entry->script_buf), MAX_BONUS_SCRIPT_LENGTH);
		bonus.tick = timer->tick - gettick();
		bonus.flag = entry->flag;
		bonus.type = entry->type;
		bonus.icon = entry->icon;
		to->list.push_back(bonus);
	}
}
void host_unpack_bonuses(map_session_data* sd, struct host_bonuses* from) {
	for (int32 i = 0; i < from->list.size(); i++) {
		struct s_bonus_script_entry* entry = pc_bonus_script_add(sd, from->list[i].script_str, from->list[i].tick, (enum efst_type)from->list[i].icon, from->list[i].flag, from->list[i].type);
		if (entry != nullptr)
			linkdb_insert(&sd->bonus_script.head, entry, entry);
	}
	if (sd->bonus_script.head != nullptr)
		status_calc_pc(sd, SCO_NONE);
}
// Achievements and letters are only asked for once per login.
bool host_moving;
bool host_arriving;
// The parts of pc_reg_received that ask others, or read variables.
void host_online(map_session_data* sd, bool first) {
	if (first) {
		sd->state.connect_new = 1;
		// The client forgets the goods of the cash shop.
		sd->status.cashshop_sent = false;
		if (battle_config.item_auto_get)
			sd->state.autoloot = 10000;
		if (battle_config.disp_experience)
			sd->state.showexp = 1;
		if (battle_config.disp_zeny)
			sd->state.showzeny = 1;
		if (!(battle_config.display_skill_fail & 2))
			sd->state.showdelay = 1;
	} else
		sd->state.changemap = 1;
	sd->state.active = 0;
	host_moving = !first;
	host_arriving = true;
	pc_reg_received(sd);
	host_arriving = false;
	host_moving = false;
	sd->mail.changed = !first;
	sd->state.active = 1;
	sd->state.pc_loaded = true;
	sd->vars_received = 0x7;
}
// Names of characters who are away are not kept.
void map_delnickdb(int32 charid, const char* name) { }
void map_addnickdb(int32 charid, const char* nick) { }
// There are texts in one language.
int32 msg_checklangtype(int32 lang, bool display) { return lang == 0 ? 1 : -1; }
int32 chrif_auth_finished(const map_session_data* sd) { return 1; }
int32 chrif_skillcooldown_request(uint32 account_id, uint32 char_id) { return 0; }
int32 chrif_bsdata_request(uint32 char_id) { return 0; }
void intif_request_questlog(map_session_data* sd) { }
void intif_request_achievements(uint32 char_id) {
	if (host_moving)
		return;
	WFIFOHEAD(char_fd, 6);
	WFIFOW(char_fd, 0) = 0x3062;
	WFIFOL(char_fd, 2) = char_id;
	WFIFOSET(char_fd, 6);
}
int32 intif_Mail_requestinbox(uint32 char_id, unsigned char flag, enum mail_inbox_type type) {
	if (host_moving)
		return 1;
	WFIFOHEAD(char_fd, 8);
	WFIFOW(char_fd, 0) = 0x3048;
	WFIFOL(char_fd, 2) = char_id;
	WFIFOB(char_fd, 6) = flag;
	WFIFOB(char_fd, 7) = type;
	WFIFOSET(char_fd, 8);
	return 1;
}
// The parts of pc_authok that do not talk to others.
void host_player(map_session_data* sd, int32 id, int32 char_id, int32 sex) {
	t_tick tick = gettick();
	pc_setnewpc(sd, id, char_id, 0, tick, sex, id);
	sd->fd = id;
	sd->class_ = pc_jobid2mapid(sd->status.class_);
	sd->followtimer = INVALID_TIMER;
	sd->invincible_timer = INVALID_TIMER;
	sd->npc_timer_id = INVALID_TIMER;
	sd->pvp_timer = INVALID_TIMER;
	sd->expiration_tid = INVALID_TIMER;
	sd->autotrade_tid = INVALID_TIMER;
	sd->respawn_tid = INVALID_TIMER;
	sd->tid_queue_active = INVALID_TIMER;
	sd->macro_detect.timer = INVALID_TIMER;
	sd->skill_keep_using.tid = INVALID_TIMER;
	sd->rental_timer = INVALID_TIMER;
	sd->canuseitem_tick = tick;
	sd->canusecashfood_tick = tick;
	sd->canequip_tick = tick;
	sd->cantalk_tick = tick;
	sd->canskill_tick = tick;
	sd->cansendmail_tick = tick;
	sd->idletime = last_tick;
	sd->regen.tick.hp = tick;
	sd->regen.tick.sp = tick;
	for (int32 i = 0; i < MAX_SPIRITBALL; i++)
		sd->spirit_timer[i] = INVALID_TIMER;
	for (int32 i = 0; i < MAX_EVENTTIMER; i++)
		sd->eventtimer[i] = INVALID_TIMER;
	for (int32 i = 0; i < 3; i++)
		sd->hate_mob[i] = -1;
	for (int32 i = 0; i < EQI_MAX; i++) {
		sd->equip_index[i] = -1;
		sd->equip_switch_index[i] = -1;
	}
	sd->sc.option = sd->status.option;
	pc_group_pc_load(sd);
	unit_dataset(sd);
	sd->guild_x = -1;
	sd->guild_y = -1;
	sd->last_addeditem_index = -1;
	sd->npc_item_flag = battle_config.item_enabled_npc;
	sd->regs.vars = i64db_alloc(0);
	sd->vars_ok = true;
	sd->vars_received = 0x7;
	sd->state.active = 1;
	sd->state.pc_loaded = true;
	sd->prev = sd;
	status_set_viewdata(sd, sd->status.class_);
}
// A character that was never saved with these.
void host_newborn(map_session_data* sd) {
	sd->status.body = sd->status.class_;
	sd->status.inventory_slots = INVENTORY_BASE_SIZE;
}
// Cart and storage were filled by the server.
void host_stores(map_session_data* sd, int32 stored) {
	sd->inventory.type = TABLE_INVENTORY;
	sd->inventory.id = sd->status.char_id;
	sd->inventory.max_amount = MAX_INVENTORY;
	sd->cart.type = TABLE_CART;
	sd->cart.id = sd->status.char_id;
	sd->cart.max_amount = MAX_CART;
	sd->storage.type = TABLE_STORAGE;
	sd->storage.id = sd->status.account_id;
	sd->storage.max_amount = MAX_STORAGE;
	sd->storage.state.put = 1;
	sd->storage.state.get = 1;
	sd->storage.amount = stored;
}
// For a player who just logged in, came from another map, or changed.
enum { HOST_CHANGED, HOST_LOGIN, HOST_MOVED };
void host_calc(map_session_data* sd, int32 why) {
	pc_setinventorydata(*sd);
	pc_setequipindex(sd);
	// Before, or the skills seem to change and are all sent again.
	if (why != HOST_CHANGED)
		pc_calc_skilltree(sd);
	if (why == HOST_MOVED) {
		// What SCO_FIRST does, but without the scripts for putting items on.
		sd->battle_status.hp = sd->status.hp;
		sd->battle_status.sp = sd->status.sp;
		sd->battle_status.ap = sd->status.ap;
		sd->regen.sregen = &sd->sregen;
		sd->regen.ssregen = &sd->ssregen;
	}
	status_calc_pc(sd, why == HOST_LOGIN ? SCO_FIRST : SCO_FORCE);
}
void host_job(map_session_data* sd) {
	sd->class_ = pc_jobid2mapid(sd->status.class_);
	status_set_viewdata(sd, sd->status.class_);
	pc_calc_skilltree(sd);
}
int32 host_window(map_session_data* sd, int32 which) {
	switch (which) {
		case 0: return pc_leftside_atk(sd);
		case 1: return pc_rightside_atk(sd);
		case 2: return pc_leftside_matk(sd);
		case 3: return pc_rightside_matk(sd);
		case 4: return pc_leftside_def(sd);
		case 5: return pc_rightside_def(sd);
		case 6: return pc_leftside_mdef(sd);
		case 7: return pc_rightside_mdef(sd);
		case 8: return sd->battle_status.hit;
		case 9: return sd->battle_status.flee;
		case 10: return sd->battle_status.flee2 / 10;
		case 11: return sd->battle_status.cri / 10;
		case 12: return sd->battle_status.amotion;
		case 13: return sd->max_weight;
		case 14: return sd->battle_status.rhw.range;
	}
	return 0;
}
mob_data* host_monster(int32 mob_id, int32 m, int32 x, int32 y, int32 level) {
	struct spawn_data data = {};
	data.m = m;
	data.x = x;
	data.y = y;
	data.id = mob_id;
	data.level = level;
	mob_data* md = mob_spawn_dataset(&data);
	if (mob_id == MOBID_EMPERIUM)
		host_emperium(md);
	t_tick tick = gettick();
	status_calc_mob(md, SCO_FIRST);
	mob_setstate(*md, MSS_IDLE);
	md->next_walktime = tick;
	md->last_canmove = tick;
	md->last_skillcheck = tick;
	if (md->db->option)
		md->sc.option = md->db->option;
	md->prev = md;
	return md;
}
bool host_casts_on_spawn(int32 mob_id) {
	std::shared_ptr<s_mob_db> db = mob_db.find(mob_id);
	if (db == nullptr)
		return false;
	for (const auto& skill : db->skill) {
		if (skill->cond1 == MSC_SPAWN)
			return true;
	}
	return false;
}
// The end of mob_spawn, once everybody around can see the monster.
void host_spawned(mob_data* md) {
	t_tick tick = gettick();
	skill_unit_move(md, tick, 1);
	mobskill_use(md, tick, MSC_SPAWN);
}
// Shows a player something that came into view, or hides what left it.
void host_see(map_session_data* sd, block_list* bl, bool visible) {
	if (visible) {
		if (bl->type == BL_SKILL)
			clif_getareachar_skillunit(sd, (skill_unit*)bl, SELF, false);
		else if (bl->type != BL_CHAT)
			clif_getareachar_unit(sd, bl);
	} else {
		if (bl->type == BL_SKILL)
			clif_clearchar_skillunit((skill_unit*)bl, sd->fd);
		else if (bl->type != BL_CHAT)
			clif_clearunit_single(bl->id, CLR_OUTSIGHT, *sd);
	}
}
void host_status(map_session_data* sd, int32 type, int32 val1, int32 val2, int32 val3, int32 val4, t_tick tick) {
	// This one asks who put it on.
	block_list* src = type == SC_C_MARKER ? sd : nullptr;
	status_change_start(src, sd, (sc_type)type, 10000, val1, val2, val3, val4, tick,
		SCSTART_NOAVOID | SCSTART_NOTICKDEF | SCSTART_LOADED | SCSTART_NORATEDEF);
}
// Arriving players do not feel each effect as it is put on: all at once here.
void host_effects(map_session_data* sd) {
	status_calc_bl_(sd, status_db.getSCB_BATTLE(), SCO_FORCE);
}
// One line per status effect: its kind, the time left and its four values.
void host_statuses(map_session_data* sd, std::vector<int64>& out) {
	out.clear();
	for (const auto& [type, sce] : sd->sc.data) {
		t_tick left = INFINITE_TICK;
		if (sce.timer != INVALID_TIMER) {
			const struct TimerData* timer = get_timer(sce.timer);
			if (timer == nullptr || timer->func != status_change_timer)
				continue;
			left = timer->tick > gettick() ? timer->tick - gettick() : 0;
		}
		out.push_back(type);
		out.push_back(left);
		out.push_back(sce.val1);
		out.push_back(sce.val2);
		out.push_back(sce.val3);
		out.push_back(sce.val4);
	}
}
void host_regen(t_tick tick) {
	natural_heal_diff_tick = DIFF_TICK(tick, natural_heal_prev_tick);
	map_foreachregen(status_natural_heal);
	natural_heal_prev_tick = tick;
}
void host_flag(struct map_data* data, int32 flag, int32 value) {
	data->setMapFlag((enum e_mapflag)flag, value);
}
void host_cooldowns(map_session_data* sd, std::vector<int64>& out) {
	out.clear();
	for (const auto& [skill_id, tid] : sd->scd) {
		const struct TimerData* timer = get_timer(tid);
		if (timer == nullptr || timer->func != skill_blockpc_end)
			continue;
		out.push_back(skill_id);
		out.push_back(timer->tick - gettick());
	}
}
int32 host_attack_mob(mob_data* md, int32 target) {
	t_tick tick = gettick();
	md->target_id = target;
	mob_setstate(*md, MSS_BERSERK);
	if (md->ud.skilltimer != INVALID_TIMER)
		return 1;
	if (mobskill_use(md, tick, -1))
		return 1;
	unit_attack(md, target, 0);
	return 0;
}
int32 host_chase_mob(mob_data* md, int32 target) {
	md->target_id = target;
	mob_setstate(*md, md->state.aggressive ? MSS_FOLLOW : MSS_RUSH);
	if (md->ud.skilltimer != INVALID_TIMER)
		return 1;
	return mobskill_use(md, gettick(), -1);
}
// The script of a condition hands over its result here.
bool host_condition;
int32 buildin_achievement_condition(struct script_state* st) {
	host_condition = script_getnum(st, 2) != 0;
	return SCRIPT_CMD_SUCCESS;
}
bool achievement_check_condition(struct script_code* condition, map_session_data* sd) {
	host_condition = false;
	run_script(condition, 0, sd->id, 0);
	return host_condition;
}
void host_think(block_list* bl, t_tick tick) {
	if (bl->type == BL_PET)
		pet_ai_sub_hard((pet_data*)bl, ((pet_data*)bl)->master, tick);
	else
		elemental_ai_sub_timer((s_elemental_data*)bl, ((s_elemental_data*)bl)->master, tick);
}
// Pets and the like go into the hub's records, where the next map finds them.
void host_free_follower(block_list* bl) {
	if (bl->prev != nullptr)
		unit_remove_map_(bl, CLR_OUTSIGHT, "", 0, "");
	unit_free(bl, CLR_OUTSIGHT);
}
// The part of `pc_setpos` that comes before the way to the other map: whether
// the player may go, and what ends on the way.
int32 host_may_leave(map_session_data* sd, int32 mapindex) {
	if (sd->state.autotrade && (sd->vender_id || sd->buyer_id))
		return SETPOS_AUTOTRADE;
	if (battle_config.revive_onwarp && pc_isdead(sd)) {
		pc_setstand(sd, true);
		pc_setrestartvalue(sd, 1);
	}
	if (sd->mapindex == mapindex)
		return SETPOS_OK;
	if (!sd->sc.empty()) {
		if (sd->sc.cant.warp)
			return SETPOS_MAPINDEX;
		for (const auto& it : status_db) {
			status_change_entry* sce = sd->sc.getSCE(it.first);
			if (sce == nullptr)
				continue;
			if (it.second->flag[SCF_REMOVEONMAPWARP]) {
				status_change_end(sd, (sc_type)it.first);
				continue;
			}
			if (it.second->flag[SCF_RESTARTONMAPWARP] && it.second->skill_id > 0) {
				if (sce->timer != INVALID_TIMER)
					delete_timer(sce->timer, status_change_timer);
				sce->timer = add_timer(gettick() + skill_get_time(it.second->skill_id, sce->val1), status_change_timer, sd->id, it.first);
			}
		}
	}
	if (sd->bg_id && !map_getmapflag(map_mapindex2mapid(mapindex), MF_BATTLEGROUND))
		host_bg_leave(sd, false, true, false);
	if (battle_config.loose_ap_on_map && mapdata_flag_vs(map_getmapdata(mapindex)))
		status_percent_damage(nullptr, sd, 0, 0, 100, 0);
	return SETPOS_OK;
}
// The NPC the player is talking to, or 0. Meanwhile there is no trading.
void host_talk(map_session_data* sd, int32 npc) {
	sd->npc_id = npc;
	if (npc == 0)
		sd->npc_item_flag = battle_config.item_enabled_npc;
}
// The first part of leaving a map. What is saved of the player is read after
// it, as some of it ends here.
void host_leave(map_session_data* sd, bool quits) {
	if (sd->state.vending)
		vending_closevending(sd);
	else if (sd->state.buyingstore)
		buyingstore_close(sd);
	if (sd->state.autotrade)
		host_note_trade(sd);
	if (sd->pd != nullptr)
		pet_lootitem_drop(*sd->pd, sd);
	if (sd->clan != nullptr)
		host_clan_out(sd, quits ? -2 : 0);
	host_bg_out(sd);
	if (quits) {
		host_tell_friends(sd, false);
		if (sd->ed)
			elemental_clean_effect(sd->ed);
		pc_crimson_marker_clear(sd);
		party_booking_delete(sd);
		host_everywhere("host_channel_gone_all", sd->status.char_id, 0, 0, 0, "");
		for (const auto& it : status_db) {
			std::bitset<SCF_MAX>& flag = it.second->flag;
			status_change_entry* sce = sd->sc.getSCE(it.first);
			if (sce == nullptr)
				continue;
			if ((flag[SCF_NOSAVEINFINITE] && (sce->val4 > 0 || sce->timer == INVALID_TIMER)) || flag[SCF_NOSAVE]
				|| ((battle_config.debuff_on_logout & 1) && flag[SCF_DEBUFF])
				|| ((battle_config.debuff_on_logout & 2) && !flag[SCF_DEBUFF]))
				status_change_end(sd, (sc_type)it.first);
		}
	}
	unit_remove_map_(sd, CLR_OUTSIGHT, "", 0, "");
	if (sd->pd != nullptr)
		host_free_follower(sd->pd);
	if (sd->hd != nullptr)
		host_free_follower(sd->hd);
	if (sd->md != nullptr)
		host_free_follower(sd->md);
	if (sd->ed != nullptr)
		host_free_follower(sd->ed);
	if (sd->achievement_data.save)
		intif_achievement_save(sd);
}
// The second part frees what is left. On the way to another map nobody must
// hear that the player went offline.
void host_free(map_session_data* sd, bool quits) {
	if (quits) {
		unit_free(sd, CLR_OUTSIGHT);
		return;
	}
	pc_delinvincibletimer(sd);
	if (sd->followtimer != INVALID_TIMER)
		pc_stop_following(sd);
	if (sd->duel_invite > 0)
		duel_reject(sd->duel_invite, sd);
	channel_pcquit(sd, 0xF);
	mob_removeslaves(sd);
	if (sd->status.party_id > 0) {
		struct party_data* p = party_search(sd->status.party_id);
		for (int32 i = 0; p != nullptr && i < MAX_PARTY; i++) {
			if (p->data[i].sd == sd)
				memset(&p->data[i], 0, sizeof(p->data[0]));
		}
	}
	if (sd->guild != nullptr) {
		int32 i = guild_getindex(sd->guild->guild, sd->status.account_id, sd->status.char_id);
		if (i >= 0)
			sd->guild->guild.member[i].sd = nullptr;
	}
	skill_clear_unitgroup(sd);
	status_change_clear(sd, 1);
}
// Castles and sieges. Whatever a map changes about them it tells to all, who
// take it over before they run their next rule.
enum { HOST_ALL_CASTLES = -1 };
bool host_tell_castle(int32 castle_id, int32 index, int32 value);
// All maps share the table of castles. A map can only change numbers in it, so
// there must be a place for each guardian from the start.
#define HOST_TEMP_GUARDIANS 100
void host_prepare_castles() {
	for (const auto& pair : castle_db) {
		std::shared_ptr<guild_castle> gc = pair.second;
		for (int32 i = 0; i < MAX_GUARDIANS; i++) {
			// Writing only the zero would leave the place unused.
			gc->guardian[i].id = 1;
			gc->guardian[i].id = 0;
		}
		CREATE(gc->temp_guardians, int32, HOST_TEMP_GUARDIANS);
		gc->temp_guardians_max = HOST_TEMP_GUARDIANS;
	}
}
// Scripts here ask about castles, or show the emblems of their owners.
bool host_minds;
bool host_taking;
void host_mind_castles() { host_minds = true; }
int32 intif_guild_castle_datasave(int32 castle_id, int32 index, int32 value) {
	if (host_taking || !host_tell_castle(castle_id, index, value))
		return 1;
	WFIFOHEAD(char_fd, 9);
	WFIFOW(char_fd, 0) = 0x3041;
	WFIFOW(char_fd, 2) = castle_id;
	WFIFOB(char_fd, 4) = index;
	WFIFOL(char_fd, 5) = value;
	WFIFOSET(char_fd, 9);
	return 1;
}
void host_castle(int32 castle_id, int32 index, int32 value) {
	if (castle_id == HOST_ALL_CASTLES) {
		if (index == 1)
			agit_flag = value;
		else if (index == 2)
			agit2_flag = value;
		else
			agit3_flag = value;
		return;
	}
	std::shared_ptr<guild_castle> gc = castle_db.find(castle_id);
	if (gc == nullptr)
		return;
	if (index != CD_GUILD_ID || gc->guild_id != value) {
		host_taking = true;
		guild_castledatasave(castle_id, index, value);
		host_taking = false;
	}
	if (index == CD_GUILD_ID && value > 0 && host_minds && guild_search(value) == nullptr)
		guild_request_info(value);
}
int32 host_castle_value(int32 castle_id, int32 index) {
	if (castle_id == HOST_ALL_CASTLES)
		return index == 1 ? agit_flag : index == 2 ? agit2_flag : agit3_flag;
	std::shared_ptr<guild_castle> gc = castle_db.find(castle_id);
	if (gc == nullptr)
		return -1;
	switch (index) {
	case CD_GUILD_ID: return gc->guild_id;
	case CD_CURRENT_ECONOMY: return gc->economy;
	case CD_CURRENT_DEFENSE: return gc->defense;
	case CD_INVESTED_ECONOMY: return gc->triggerE;
	case CD_INVESTED_DEFENSE: return gc->triggerD;
	case CD_ENABLED_KAFRA: return gc->visibleC;
	}
	if (index >= CD_ENABLED_GUARDIAN00 && index < CD_MAX)
		return gc->guardian[index - CD_ENABLED_GUARDIAN00].visible;
	return -1;
}

bool host_guards_against(block_list* guardian, int32 id) {
	block_list* target = map_id2bl(id);
	return target && battle_check_target(guardian, target, BCT_ENEMY) > 0;
}
// Starts or ends a siege on all maps; false if there is nothing to do.
bool host_agit(int32 which, bool on, const char* event) {
	if (!host_tell_castle(HOST_ALL_CASTLES, which, on))
		return false;
	host_castle(HOST_ALL_CASTLES, which, on);
	npc_event_runall(event);
	return true;
}
bool guild_agit_start(void) { return host_agit(1, true, script_config.agit_start_event_name); }
bool guild_agit_end(void) { return host_agit(1, false, script_config.agit_end_event_name); }
bool guild_agit2_start(void) { return host_agit(2, true, script_config.agit_start2_event_name); }
bool guild_agit2_end(void) { return host_agit(2, false, script_config.agit_end2_event_name); }
bool guild_agit3_start(void) { return host_agit(3, true, script_config.agit_start3_event_name); }
bool guild_agit3_end(void) { return host_agit(3, false, script_config.agit_end3_event_name); }
// Several maps may know the guild, but the castle's scripts must run once.
void castle_guild_broken_sub(int32 guild_id) {
	char name[EVENT_NAME_LENGTH];
	for (const auto& pair : castle_db) {
		std::shared_ptr<guild_castle> gc = pair.second;
		if (gc->guild_id != guild_id || map_mapindex2mapid(gc->mapindex) != host_map)
			continue;
		safesnprintf(name, EVENT_NAME_LENGTH, "%s::%s", gc->castle_event, script_config.guild_break_event_name);
		npc_event_do(name);
		guild_castledatasave(gc->castle_id, CD_GUILD_ID, 0);
	}
}
// The number of a guild's emblem. A guild that nobody here is in may have to
// be asked for; its flags are shown again when it comes.
int32 host_emblem(int32 guild_id) {
	auto g = guild_search(guild_id);
	if (g != nullptr)
		return g->guild.emblem_id;
	if (guild_id > 0)
		guild_request_info(guild_id);
	return 0;
}
// What mob_once_spawn does for the Emperium of a castle.
void host_emperium(mob_data* md) {
	std::shared_ptr<guild_castle> gc = castle_db.mapindex2gc(md->m);
	if (gc == nullptr)
		return;
	md->guardian_data = (struct guardian_data*)aCalloc(1, sizeof(struct guardian_data));
	md->guardian_data->castle = gc;
	md->guardian_data->number = MAX_GUARDIANS;
	md->guardian_data->guild_id = gc->guild_id;
	auto g = guild_search(gc->guild_id);
	if (g != nullptr) {
		md->guardian_data->emblem_id = g->guild.emblem_id;
		safestrncpy(md->guardian_data->guild_name, g->guild.name, NAME_LENGTH);
	} else if (gc->guild_id != 0)
		add_timer(gettick() + battle_config.mob_respawn_time, mob_spawn_guardian_sub, md->id, gc->guild_id);
}
// Nobody here belongs to the group any more, so news about it stay away. The
// owners of castles are still asked for by scripts.
bool host_forget(int32 kind, int32 id) {
	if (kind == 0) {
		idb_remove(party_db, id);
		return true;
	}
	for (const auto& pair : castle_db) {
		if (host_minds && pair.second->guild_id == id)
			return false;
	}
	guild_db.erase(id);
	return true;
}
int32 DBMap::foreach(DBMap* db, DBApply func, ...) {
	int32 sum = 0;
	std::vector<int64> keys;
	for (const auto& entry : db->data)
		keys.push_back(entry.first);
	for (int64 key : keys) {
		auto it = db->data.find(key);
		if (it == db->data.end())
			continue;
		va_list args;
		va_start(args, func);
		sum += func(key, it->second, args);
		va_end(args);
	}
	return sum;
}
void host_skill(map_session_data* sd, uint16 id, uint8 level, uint8 flag) {
	uint16 index = skill_get_index(id);
	if (index == 0)
		return;
	sd->status.skill[index].id = id;
	sd->status.skill[index].lv = level;
	sd->status.skill[index].flag = flag;
}
// The inventory was changed by the server.
void host_items(map_session_data* sd) {
	pc_setinventorydata(*sd);
	sd->weight = 0;
	for (int32 i = 0; i < MAX_INVENTORY; i++) {
		if (sd->inventory_data[i] != nullptr)
			sd->weight += sd->inventory_data[i]->weight * sd->inventory.u.items_inventory[i].amount;
	}
}
// Lets rAthena's own handler answer a packet, which is in packet_in.
bool host_packet(map_session_data* sd, int32 cmd) {
	if (cmd < MIN_PACKET_DB || cmd >= MAX_PACKET_DB || packet_db[cmd].func == nullptr)
		return false;
	packet_db[cmd].func(sd->fd, sd);
	return true;
}
void host_name(map_session_data* sd, int32 id) {
	if (block_list* bl = map_id2bl(id))
		clif_name(sd, bl, SELF);
}
// clif_parse_WalkToXY after it has read the packet.
void host_walk(map_session_data* sd, int32 x, int32 y) {
	if (sd->sc.opt1 && (sd->sc.opt1 == OPT1_STONEWAIT || sd->sc.opt1 == OPT1_BURNING))
		;
	else if (pc_cant_act(sd))
		return;
	if (sd->sc.getSCE(SC_RUN) || sd->sc.getSCE(SC_WUGDASH))
		return;
	if (sd->sc.getSCE(SC_CLOAKING))
		skill_check_cloaking(sd, sd->sc.getSCE(SC_CLOAKING));
	status_change_end(sd, SC_ROLLINGCUTTER);
	status_change_end(sd, SC_CRESCIVEBOLT);
	status_change_end(sd, SC_KI_SUL_RAMPAGE);
	pc_delinvincibletimer(sd);
	sd->idletime = last_tick;
	unit_walktoxy(sd, x, y, 4);
}
// clif_parse_EquipItem and clif_parse_UnequipItem likewise.
void host_equip(map_session_data* sd, int32 index, int32 position) {
	if (sd->state.storage_flag || sd->sc.opt1)
		;
	else if (pc_cant_act2(sd))
		return;
	if (!sd->inventory.u.items_inventory[index].identify) {
		clif_equipitemack(*sd, ITEM_EQUIP_ACK_FAIL, index);
		return;
	}
	if (!sd->inventory_data[index])
		return;
	if (sd->inventory_data[index]->type == IT_PETARMOR) {
		pet_equipitem(sd, index);
		return;
	}
	if (sd->inventory_data[index]->type == IT_AMMO)
		position = EQP_AMMO;
	pc_equipitem(sd, index, position);
}
// The server runs the script of a used item itself.
struct script_code* host_script_of(map_session_data* sd, int32 index) {
	return sd->inventory_data[index] != nullptr ? sd->inventory_data[index]->script : nullptr;
}
void host_potions(int32 strength) { potion_flag = strength; }
void host_unequip(map_session_data* sd, int32 index) {
	if (sd->state.storage_flag || sd->sc.opt1)
		;
	else if (pc_cant_act2(sd))
		return;
	pc_unequipitem(sd, index, 1);
}
// The parts of clif_parse_LoadEndAck that are not the server's own.
void host_arrive(map_session_data* sd, bool first) {
	struct map_data* mapdata = map_getmapdata(sd->m);
	sd->state.warping = 0;
	sd->state.connect_new = first;
	sd->state.changemap = !first;
	pc_set_costume_view(sd);
	clif_equipswitch_list(sd);
	if (pc_iscarton(sd)) {
		clif_cartlist(sd);
		clif_updatestatus(*sd, SP_CARTINFO);
	}
	if (sd->status.guild_id)
		guild_send_memberinfoshort(sd, 1);
	pc_setinvincibletimer(*sd);
	mapdata->users++;
	if (!pc_isinvisible(sd))
		mapdata->users_pvp++;
	if (!pc_isinvisible(sd) && mapdata->getMapFlag(MF_PVP)) {
		if (!battle_config.pk_mode) {
			if (!mapdata->getMapFlag(MF_PVP_NOCALCRANK))
				sd->pvp_timer = add_timer(gettick() + 200, pc_calc_pvprank_timer, sd->id, 0);
			sd->pvp_rank = 0;
			sd->pvp_lastusers = 0;
			sd->pvp_point = 5;
			sd->pvp_won = 0;
			sd->pvp_lost = 0;
		}
		clif_map_property(sd, MAPPROPERTY_FREEPVPZONE, SELF);
	} else if (mapdata->getMapFlag(MF_GVG_DUNGEON))
		clif_map_property(sd, MAPPROPERTY_FREEPVPZONE, SELF);
	else if (mapdata_flag_gvg(mapdata))
		clif_map_property(sd, MAPPROPERTY_AGITZONE, SELF);
	else
		clif_map_property(sd, MAPPROPERTY_NOTHING, SELF);
	if (sd->status.party_id) {
		party_send_movemap(sd);
		clif_party_hp(*sd);
	}
	if (first) {
		clif_skillinfoblock(*sd);
		clif_hotkeys_send(sd, 0);
		clif_hotkeys_send(sd, 1);
		clif_updatestatus(*sd, SP_NEXTBASEEXP);
		clif_updatestatus(*sd, SP_NEXTJOBEXP);
		clif_friendslist_send(*sd);
		if (sd->sc.option & OPTION_FALCON)
			clif_status_load(sd, EFST_FALCON, 1);
		else if (sd->sc.option & (OPTION_RIDING | OPTION_DRAGON))
			clif_status_load(sd, EFST_RIDING, 1);
		else if (sd->sc.option & OPTION_WUGRIDER)
			clif_status_load(sd, EFST_WUGRIDER, 1);
		else if (sd->sc.getSCE(SC_ALL_RIDING))
			clif_status_load(sd, EFST_ALL_RIDING, 1);
		if (sd->status.manner < 0)
			sc_start(sd, sd, SC_NOCHAT, 100, 0, 0);
		int32 lv = pc_checkskill(sd, SG_KNOWLEDGE);
		if (lv > 0 && (sd->m == sd->feel_map[0].m || sd->m == sd->feel_map[1].m || sd->m == sd->feel_map[2].m))
			sc_start(sd, sd, SC_KNOWLEDGE, 100, lv, skill_get_time(SG_KNOWLEDGE, lv));
		host_tell_friends(sd, true);
	}
	if (sd->status.clan_id)
		host_clan_in(sd, first ? 2 : 0);
	sd->instance_id = host_instance_of(IM_CHAR, sd->status.char_id);
	clif_instance_info(*sd);
	bool notices = first || !battle_config.hide_map_change_notices;
	if (notices) {
		clif_partyinvitationstate(*sd);
		clif_equipcheckbox(*sd);
		clif_pet_autofeed_status(sd, false);
	}
	pc_show_questinfo_reinit(sd);
	pc_show_questinfo(sd);
	if (notices) {
		clif_configuration(sd, CONFIG_CALL, sd->status.disable_call);
		clif_configuration(sd, CONFIG_DISABLE_SHOWCOSTUMES, sd->status.disable_showcostumes);
	}
	clif_reputation_list(*sd);
	if (night_flag && mapdata->getMapFlag(MF_NIGHTENABLED)) {
		sd->state.night = 1;
		clif_status_load(sd, EFST_SKE, 1);
	} else if (sd->state.night) {
		sd->state.night = 0;
		clif_status_load(sd, EFST_SKE, 0);
	}
	if (!first) {
		// Everything was already calculated for this map.
		status_change_clear_onChangeMap(sd, &sd->sc);
		clif_pk_mode_message(sd);
	}
	map_iwall_get(sd);
	if (channel_config.map_tmpl.name[0] && (channel_config.map_tmpl.opt & CHAN_OPT_AUTOJOIN) && !mapdata->instance_id && !mapdata->getMapFlag(MF_NOMAPCHANNELAUTOJOIN))
		channel_mjoin(sd);
	if (sd->guild && (first || (notices && battle_config.guild_notice_changemap > 0)))
		clif_guild_notice(*sd);
	mail_clear(sd);
	if (sd->guild && sd->state.gmaster_flag) {
		guild_guildaura_refresh(sd, GD_LEADERSHIP, guild_checkskill(sd->guild->guild, GD_LEADERSHIP));
		guild_guildaura_refresh(sd, GD_GLORYWOUNDS, guild_checkskill(sd->guild->guild, GD_GLORYWOUNDS));
		guild_guildaura_refresh(sd, GD_SOULCOLD, guild_checkskill(sd->guild->guild, GD_SOULCOLD));
		guild_guildaura_refresh(sd, GD_HAWKEYES, guild_checkskill(sd->guild->guild, GD_HAWKEYES));
	}
	if (pc_checkskill(sd, SG_DEVIL) && ((sd->class_ & MAPID_THIRDMASK) == MAPID_STAR_EMPEROR || pc_is_maxjoblv(sd)))
		clif_status_load(sd, EFST_DEVIL1, 1);
	if (sd->sc.opt2)
		clif_changeoption(sd);
	clif_weather_check(sd);
	skill_usave_trigger(sd);
	skill_unit_move(sd, gettick(), 1);
	if (sd->mail.inbox.unread)
		clif_Mail_new(sd, 0, nullptr, nullptr);
	sd->state.connect_new = 0;
	sd->state.changemap = 0;
}
// The hub tells the friends, and the player which of them are there.
void host_tell_friends(map_session_data* sd, bool online) {
	int32 count;
	ARR_FIND(0, MAX_FRIENDS, count, sd->status.friends[count].char_id == 0);
	if (count == 0)
		return;
	WFIFOHEAD(char_fd, 13 + count * 4);
	WFIFOW(char_fd, 0) = 0x3f05;
	WFIFOW(char_fd, 2) = 13 + count * 4;
	WFIFOL(char_fd, 4) = sd->status.account_id;
	WFIFOL(char_fd, 8) = sd->status.char_id;
	WFIFOB(char_fd, 12) = online;
	for (int32 i = 0; i < count; i++)
		WFIFOL(char_fd, 13 + i * 4) = sd->status.friends[i].char_id;
	WFIFOSET(char_fd, 13 + count * 4);
}

// Instances. The server has them all; each map copies what concerns its rules
// before it runs the next one.
int32 host_make_instance(struct s_instance_db* db, int32 mode, int32 owner);
bool host_end_instance(int32 id);
bool host_read_instance(int32 id, std::vector<int64>& numbers);
int32 host_instance_of_npc(int32 npc);
int32 host_instance_of(int32 mode, int32 owner) {
	for (const auto& entry : instances) {
		if (mode != IM_NONE && entry.second->mode == mode && entry.second->owner_id == owner)
			return entry.first;
	}
	return 0;
}
void host_own_instance(int32 mode, int32 owner) {
	int32 id = host_instance_of(mode, owner);
	if (mode == IM_CHAR) {
		map_session_data* sd = map_charid2sd(owner);
		if (sd != nullptr)
			sd->instance_id = id;
	} else if (mode == IM_PARTY) {
		struct party_data* party = party_search(owner);
		if (party != nullptr)
			party->instance_id = id;
	} else if (mode == IM_GUILD) {
		auto g = guild_search(owner);
		if (g != nullptr)
			g->instance_id = id;
	} else if (mode == IM_CLAN) {
		struct clan* clan = (struct clan*)idb_get(clan_db, owner);
		if (clan != nullptr)
			clan->instance_id = id;
	}
}
void host_learn_instance(int32 id) {
	std::vector<int64> numbers;
	std::shared_ptr<s_instance_data> idata = util::umap_find(instances, id);
	if (!host_read_instance(id, numbers)) {
		if (idata != nullptr) {
			instances.erase(id);
			host_own_instance(idata->mode, idata->owner_id);
		}
		return;
	}
	if (idata == nullptr) {
		idata = std::make_shared<s_instance_data>();
		idata->id = numbers[0];
		idata->mode = (enum e_instance_mode)numbers[1];
		idata->owner_id = numbers[2];
		idata->state = INSTANCE_BUSY;
		for (int32 i = 5; i < numbers.size(); i += 2) {
			struct s_instance_map place;
			place.m = numbers[i];
			place.src_m = numbers[i + 1];
			idata->map.push_back(place);
		}
		instances.insert({ id, idata });
		host_own_instance(idata->mode, idata->owner_id);
	}
	idata->keep_limit = numbers[3];
	idata->idle_limit = numbers[4];
}
// Right after a member changed the map, the map may not have heard about their
// party or guild yet.
static int32 host_is_member(map_session_data* sd, va_list ap) {
	int32 mode = va_arg(ap, int32), owner = va_arg(ap, int32);
	return (mode == IM_PARTY ? sd->status.party_id : sd->status.guild_id) == owner;
}
// The errors are those of the original, which makes the maps itself.
int32 instance_create(int32 owner_id, const char* name, e_instance_mode mode) {
	std::shared_ptr<s_instance_db> db = instance_search_db_name(name);
	if (db == nullptr) {
		ShowError("instance_create: Unknown instance %s creation was attempted.\n", name);
		return -1;
	}
	if ((mode == IM_CHAR && map_charid2sd(owner_id) == nullptr) || (mode == IM_PARTY && party_search(owner_id) == nullptr && (owner_id <= 0 || map_foreachpc(host_is_member, mode, owner_id) == 0))
		|| (mode == IM_GUILD && guild_search(owner_id) == nullptr && (owner_id <= 0 || map_foreachpc(host_is_member, mode, owner_id) == 0)) || (mode == IM_CLAN && clan_search(owner_id) == nullptr))
		return -2;
	int32 id = host_make_instance(db.get(), mode, owner_id);
	if (id > 0) {
		host_learn_instance(id);
		host_everywhere("host_instance_news", id, HOST_INSTANCE_NEW, 0, 0, "");
	}
	return id;
}
e_instance_enter original_instance_enter(map_session_data* sd, int32 instance_id, const char* name, int16 x, int16 y);
e_instance_enter instance_enter(map_session_data* sd, int32 instance_id, const char* name, int16 x, int16 y) {
	std::shared_ptr<s_instance_db> db = instance_search_db_name(name);
	std::shared_ptr<s_instance_data> idata = util::umap_find(instances, instance_id);
	bool early = idata != nullptr && idata->owner_id > 0
		&& ((idata->mode == IM_PARTY && sd->status.party_id == idata->owner_id && party_search(idata->owner_id) == nullptr)
			|| (idata->mode == IM_GUILD && sd->status.guild_id == idata->owner_id && guild_search(idata->owner_id) == nullptr));
	if (!early || db == nullptr)
		return original_instance_enter(sd, instance_id, name, x, y);
	if (idata->state != INSTANCE_BUSY || idata->id != db->id)
		return IE_OTHER;
	int16 m = instance_mapid(db->enter.map, instance_id);
	if (m < 0)
		return IE_OTHER;
	if (x < 0 || y < 0) {
		x = db->enter.x;
		y = db->enter.y;
	}
	return pc_setpos(sd, map_id2index(m), x, y, CLR_OUTSIGHT) ? IE_OTHER : IE_OK;
}
bool instance_destroy(int32 instance_id) {
	if (!host_end_instance(instance_id))
		return false;
	host_learn_instance(instance_id);
	return true;
}
// Each map tells its own players, one after the other.
enum { HOST_INSTANCE_NEW, HOST_INSTANCE_EMPTY, HOST_INSTANCE_ENTERED };
map_session_data* host_reader;
void instance_getsd(int32 instance_id, map_session_data*& sd, enum send_target* target) {
	sd = host_reader;
	*target = SELF;
}
bool instance_reqinfo(map_session_data* sd, int32 instance_id) {
	std::shared_ptr<s_instance_data> idata = util::umap_find(instances, instance_id);
	int32 inside = map_getmapdata(sd->m)->instance_id;
	if (idata == nullptr)
		return false;
	if (inside == 0 || inside == instance_id) {
		host_reader = sd;
		clif_instance_status(instance_id, idata->keep_limit, idata->idle_limit);
		sd->instance_mode = idata->mode;
	}
	return true;
}
bool host_owns_instance(map_session_data* sd, int32 mode, int32 owner) {
	switch (mode) {
	case IM_CHAR: return sd->status.char_id == owner;
	case IM_PARTY: return sd->status.party_id == owner;
	case IM_GUILD: return sd->status.guild_id == owner;
	case IM_CLAN: return sd->status.clan_id == owner;
	}
	return false;
}
int32 host_instance_news_sub(map_session_data* sd, va_list ap) {
	int32 id = va_arg(ap, int32);
	int32 what = va_arg(ap, int32);
	std::shared_ptr<s_instance_data> idata = util::umap_find(instances, id);
	if (idata == nullptr || !host_owns_instance(sd, idata->mode, idata->owner_id))
		return 0;
	host_reader = sd;
	if (what == HOST_INSTANCE_ENTERED) {
		clif_instance_changestatus(id, IN_NOTIFY, 0);
		return 1;
	}
	if (what == HOST_INSTANCE_NEW)
		clif_instance_create(id, 1);
	clif_instance_status(id, idata->keep_limit, idata->idle_limit);
	sd->instance_mode = idata->mode;
	return 1;
}
void host_instance_news(int32 id, int32 what, int32 c, int32 d, const char* text) { map_foreachpc(host_instance_news_sub, id, what); }
int32 host_instance_gone_sub(map_session_data* sd, va_list ap) {
	int32 type = va_arg(ap, int32);
	int32 mode = va_arg(ap, int32);
	int32 owner = va_arg(ap, int32);
	if (!host_owns_instance(sd, mode, owner))
		return 0;
	host_reader = sd;
	clif_instance_changestatus(0, (enum e_instance_notify)type, 0);
	return 1;
}
void host_instance_gone(int32 type, int32 mode, int32 owner, int32 d, const char* text) { map_foreachpc(host_instance_gone_sub, type, mode, owner); }
int32 party_recv_info(struct party* sp, uint32 char_id) {
	bool known = party_search(sp->party_id) != nullptr;
	int32 result = original_party_recv_info(sp, char_id);
	if (!known)
		host_find_instance(IM_PARTY, sp->party_id);
	return result;
}
int32 guild_recv_info(const struct mmo_guild& sg) {
	bool known = guild_search(sg.guild_id) != nullptr;
	int32 result = original_guild_recv_info(sg);
	if (!known)
		host_find_instance(IM_GUILD, sg.guild_id);
	return result;
}
// Nobody is expelled while they are in a castle, on whichever map.
bool guild_expulsion(map_session_data& sd, int32 guild_id, uint32 account_id, uint32 char_id, const char* mes) {
	if (map_id2sd(account_id) == nullptr) {
		int32 m = host_ask("where", account_id, char_id, "");
		if (m > 0 && mapdata_flag_gvg2(map_getmapdata(m)))
			return false;
	}
	return original_guild_expulsion(sd, guild_id, account_id, char_id, mes);
}
// A party or guild that was not known here may have an instance.
void host_find_instance(int32 mode, int32 owner) {
	int32 id = host_instance_of(mode, owner);
	if (id == 0)
		return;
	host_own_instance(mode, owner);
	map_foreachpc(host_instance_news_sub, id, HOST_INSTANCE_EMPTY);
}
// As script.cpp has it, which comes later.
#define push_val(stack, type, val) push_val2(stack, type, val, nullptr)
int32 script_instancegetid(struct script_state* st, e_instance_mode mode = IM_NONE) {
	if (mode == IM_NONE)
		return host_instance_of_npc(st->oid);
	map_session_data* sd = map_id2sd(st->rid);
	if (sd == nullptr)
		return 0;
	switch (mode) {
	case IM_CHAR: return host_instance_of(mode, sd->status.char_id);
	case IM_PARTY: return host_instance_of(mode, sd->status.party_id);
	case IM_GUILD: return host_instance_of(mode, sd->status.guild_id);
	case IM_CLAN: return host_instance_of(mode, sd->status.clan_id);
	}
	return 0;
}
// The other maps of the instance run by themselves.
int32 buildin_instance_warpall(struct script_state* st) {
	int32 id = script_hasdata(st, 5) ? script_getnum(st, 5) : script_instancegetid(st, IM_PARTY);
	int32 m = id > 0 ? map_mapname2mapid(script_getstr(st, 2)) : -1;
	if (m >= 0)
		m = instance_mapid(m, id);
	if (m < 0) {
		ShowError("buildin_instance_warpall: Instance map for instance ID %d is not found.\n", id);
		return SCRIPT_CMD_FAILURE;
	}
	int32 flag = script_hasdata(st, 6) ? script_getnum(st, 6) : IWA_NONE;
	host_everywhere("host_instance_warp", id, m, script_getnum(st, 3) << 16 | script_getnum(st, 4), flag, "");
	return SCRIPT_CMD_SUCCESS;
}
void host_instance_warp(int32 id, int32 m, int32 to, int32 flag, const char* text) {
	if (map_getmapdata(host_map)->instance_id == id)
		map_foreachinmap(buildin_instance_warpall_sub, host_map, BL_PC, m, to >> 16, to & 0xffff, id, flag);
}
int32 buildin_instance_list(struct script_state* st) {
	int32 source = map_mapname2mapid(script_getstr(st, 2));
	int32 mode = script_hasdata(st, 3) ? script_getnum(st, 3) : IM_MAX;
	if (source <= 0 || mode < IM_NONE) {
		ShowError("buildin_instance_list: map '%s' doesn't exist\n", script_getstr(st, 2));
		return SCRIPT_CMD_FAILURE;
	}
	int32 count = 0;
	for (const auto& entry : instances) {
		if (mode != IM_MAX && entry.second->mode != mode)
			continue;
		for (const auto& place : entry.second->map) {
			if (place.src_m == source)
				setd_sub_num(st, nullptr, ".@instance_list", count++, entry.first, nullptr);
		}
	}
	script_pushint(st, count);
	return SCRIPT_CMD_SUCCESS;
}
// Members on other maps count too; what is known of them comes from the hub.
int32 host_check_members(struct script_state* st, int32 amount, int32 count, bool fits) {
	script_pushint(st, fits && count >= amount);
	return SCRIPT_CMD_SUCCESS;
}
int32 buildin_instance_check_party(struct script_state* st) {
	int32 amount = script_hasdata(st, 3) ? script_getnum(st, 3) : 1;
	int32 min = script_hasdata(st, 4) ? script_getnum(st, 4) : 1;
	int32 max = script_hasdata(st, 5) ? script_getnum(st, 5) : MAX_LEVEL;
	struct party_data* p = party_search(script_getnum(st, 2));
	int32 count = 0;
	bool fits = p != nullptr;
	for (int32 i = 0; fits && i < MAX_PARTY; i++) {
		const struct party_member& member = p->party.member[i];
		if (member.char_id == 0 || !member.online || (p->data[i].sd != nullptr && p->data[i].sd->state.autotrade))
			continue;
		fits = member.lv >= min && member.lv <= max;
		count++;
	}
	return host_check_members(st, amount, count, fits);
}
int32 buildin_instance_check_guild(struct script_state* st) {
	int32 amount = script_hasdata(st, 3) ? script_getnum(st, 3) : 1;
	int32 min = script_hasdata(st, 4) ? script_getnum(st, 4) : 1;
	int32 max = script_hasdata(st, 5) ? script_getnum(st, 5) : MAX_LEVEL;
	auto g = guild_search(script_getnum(st, 2));
	int32 count = 0;
	bool fits = g != nullptr;
	for (int32 i = 0; fits && i < MAX_GUILD; i++) {
		const struct guild_member& member = g->guild.member[i];
		if (member.char_id == 0 || !member.online || (member.sd != nullptr && member.sd->state.autotrade))
			continue;
		fits = member.lv >= min && member.lv <= max;
		count++;
	}
	return host_check_members(st, amount, count, fits);
}

// Clans. Each map knows its own members, the hub how many there are in all.
struct clan* clan_search(int32 id) {
	struct clan* clan = (struct clan*)idb_get(clan_db, id);
	if (clan != nullptr || id < 1 || id > ARRAYLENGTH(host_clans))
		return clan;
	CREATE(clan, struct clan, 1);
	host_make_clan(clan, id);
	clan->instance_id = host_instance_of(IM_CLAN, id);
	idb_put(clan_db, id, clan);
	return clan;
}
void clif_clan_basicinfo(const map_session_data& sd) {
	const struct clan* clan = sd.clan;
	if (clan == nullptr)
		return;
	char map[MAP_NAME_LENGTH_EXT];
	mapindex_getmapname_ext(clan->map, map);
	int32 allies = clan_get_alliance_count(*clan, 0);
	int32 enemies = clan_get_alliance_count(*clan, 1);
	int32 length = 74 + (allies + enemies) * NAME_LENGTH;
	WFIFOHEAD(sd.fd, length);
	WFIFOW(sd.fd, 0) = HEADER_ZC_CLANINFO;
	WFIFOW(sd.fd, 2) = length;
	WFIFOL(sd.fd, 4) = clan->id;
	safestrncpy(WFIFOCP(sd.fd, 8), clan->name, NAME_LENGTH);
	safestrncpy(WFIFOCP(sd.fd, 32), clan->master, NAME_LENGTH);
	safestrncpy(WFIFOCP(sd.fd, 56), map, MAP_NAME_LENGTH_EXT);
	WFIFOB(sd.fd, 72) = allies;
	WFIFOB(sd.fd, 73) = enemies;
	int32 at = 74;
	for (int32 flag = 0; flag < 2; flag++) {
		for (int32 i = 0; i < MAX_CLANALLIANCE; i++) {
			if (clan->alliance[i].clan_id > 0 && clan->alliance[i].opposition == flag) {
				safestrncpy(WFIFOCP(sd.fd, at), clan->alliance[i].name, NAME_LENGTH);
				at += NAME_LENGTH;
			}
		}
	}
	WFIFOSET(sd.fd, length);
}
// Changes: 2 came online, 1 joined, 0 changed the map, -1 left, -2 went offline.
void host_clan_news(map_session_data* sd, int32 change) {

	WFIFOHEAD(char_fd, 18);
	WFIFOW(char_fd, 0) = 0x3f06;
	WFIFOL(char_fd, 2) = sd->status.account_id;
	WFIFOL(char_fd, 6) = sd->status.char_id;
	WFIFOL(char_fd, 10) = sd->status.clan_id;
	WFIFOL(char_fd, 14) = change;
	WFIFOSET(char_fd, 18);
}
void host_clan_in(map_session_data* sd, int32 change) {
	struct clan* clan = clan_search(sd->status.clan_id);
	if (clan == nullptr || sd->clan != nullptr)
		return;
	int32 index = clan_getNextFreeMemberIndex(clan);
	if (index < 0)
		return;
	sd->clan = clan;
	clan->members[index] = sd;
	clif_clan_basicinfo(*sd);
	// The answer shows how many are online.
	host_clan_news(sd, change);
}
void host_clan_out(map_session_data* sd, int32 change) {
	int32 index = clan_getMemberIndex(sd->clan, sd->status.account_id);
	if (index >= 0)
		sd->clan->members[index] = nullptr;
	sd->clan = nullptr;
	if (change != 0)
		host_clan_news(sd, change);
}
void clan_member_joined(map_session_data& sd) {
	// Those who arrive with a clan are counted by host_arrive.
	if (!host_arriving)
		host_clan_in(&sd, 1);
}
void clan_member_left(map_session_data& sd) {
	if (sd.clan != nullptr)
		host_clan_out(&sd, -1);
}
// Most maps have no member and need not know.
void clan_recv_message(int32 clan_id, uint32 account_id, const char* mes, size_t len) {

	struct clan* clan = (struct clan*)idb_get(clan_db, clan_id);

	if (clan != nullptr && clan_getavailablesd(*clan) != nullptr)
		clif_clan_message(*clan, mes, len);
}
// The text comes without a zero at its end.
int32 intif_clan_message(int32 clan_id, uint32 account_id, const char* mes, size_t len) {
	WFIFOHEAD(char_fd, len + 13);
	WFIFOW(char_fd, 0) = 0x30A1;
	WFIFOW(char_fd, 2) = len + 13;
	WFIFOL(char_fd, 4) = clan_id;
	WFIFOL(char_fd, 8) = account_id;
	safestrncpy(WFIFOCP(char_fd, 12), mes, len + 1);
	WFIFOSET(char_fd, len + 13);
	return 1;
}
void clif_clan_message(const clan& clan, const char* mes, size_t len) {
	char text[CHAT_SIZE_MAX];
	safestrncpy(text, mes, min(len + 1, sizeof(text)));
	unsigned char buf[28 + CHAT_SIZE_MAX];
	int32 size = 28 + strlen(text) + 1;
	WBUFW(buf, 0) = HEADER_ZC_NOTIFY_CLAN_CHAT;
	WBUFW(buf, 2) = size;
	// The client shows only the text, which has the name in it.
	memset(WBUFP(buf, 4), 0, NAME_LENGTH);
	safestrncpy(WBUFCP(buf, 28), text, strlen(text) + 1);
	clif_send(buf, size, clan_getavailablesd(clan), CLAN);
}

int32 intif_parse_clan_onlinecount(int32 fd) {
	struct clan* clan = (struct clan*)idb_get(clan_db, RFIFOL(fd, 2));
	if (clan != nullptr) {
		clan->connect_member = RFIFOW(fd, 6);
		clif_clan_onlinecount(*clan);
	}
	return 1;
}

// What a player here wants from one who is on another map, or the answer. The
// hub knows where everyone is. If the other is not there it comes back.
enum {
	TELL_FRIEND_ASKED, TELL_FRIEND_ANSWER, TELL_FRIEND_MADE, TELL_FRIEND_GONE, TELL_PARTY_ASKED, TELL_PARTY_ANSWER,
	TELL_GUILD_ASKED, TELL_GUILD_ANSWER, TELL_CHANNEL_BAN, TELL_CHANNEL_KICK, TELL_TEXT,
};
#define TELL_LENGTH 70
void host_tell(const map_session_data* sd, int32 char_id, const char* name, int32 what, int32 value, const char* text) {
	int32 length = strlen(text) + 1;
	WFIFOHEAD(char_fd, TELL_LENGTH + length);
	WFIFOW(char_fd, 0) = 0x3f10;
	WFIFOW(char_fd, 2) = TELL_LENGTH + length;
	WFIFOL(char_fd, 4) = char_id;
	WFIFOL(char_fd, 8) = sd->status.account_id;
	WFIFOL(char_fd, 12) = sd->status.char_id;
	safestrncpy(WFIFOCP(char_fd, 16), sd->status.name, NAME_LENGTH);
	safestrncpy(WFIFOCP(char_fd, 40), name, NAME_LENGTH);
	WFIFOW(char_fd, 64) = what;
	WFIFOL(char_fd, 66) = value;
	safestrncpy(WFIFOCP(char_fd, TELL_LENGTH), text, length);
	WFIFOSET(char_fd, TELL_LENGTH + length);
}
void host_told() {
	map_session_data* sd = map_id2sd(RFIFOL(char_fd, 4));
	if (sd == nullptr)
		return;
	int32 account_id = RFIFOL(char_fd, 8);
	int32 char_id = RFIFOL(char_fd, 12);
	int32 value = RFIFOL(char_fd, 66);
	char name[NAME_LENGTH];
	char text[CHAT_SIZE_MAX];
	safestrncpy(name, RFIFOCP(char_fd, 16), NAME_LENGTH);
	safestrncpy(text, RFIFOCP(char_fd, TELL_LENGTH), CHAT_SIZE_MAX);
	switch (RFIFOW(char_fd, 64)) {
		case TELL_FRIEND_ASKED: host_friend_asked(sd, account_id, char_id, name); break;
		case TELL_FRIEND_ANSWER: host_friend_answer(sd, account_id, char_id, name, value != 0); break;
		case TELL_FRIEND_MADE: host_friend_add(sd, account_id, char_id, name); break;
		case TELL_FRIEND_GONE: host_friend_gone(sd, account_id, char_id); break;
		case TELL_PARTY_ASKED: host_party_asked(sd, account_id, char_id, name, value, text); break;
		case TELL_PARTY_ANSWER: clif_party_invite_reply(*sd, name, (enum e_party_invite_reply)value); break;
		case TELL_GUILD_ASKED: host_guild_asked(sd, char_id, account_id, value, text); break;
		case TELL_GUILD_ANSWER: clif_guild_inviteack(*sd, value); break;
		case TELL_CHANNEL_BAN: host_channel_ban(sd, char_id, name, text, value); break;
		case TELL_CHANNEL_KICK: host_channel_kick(sd, text); break;
		case TELL_TEXT: clif_displaymessage(sd->fd, text); break;
	}
}
// The one meant by it is not online.
void host_untold() {
	map_session_data* sd = map_id2sd(RFIFOL(char_fd, 8));
	if (sd == nullptr)
		return;
	char output[CHAT_SIZE_MAX];
	switch (RFIFOW(char_fd, 64)) {
		case TELL_FRIEND_ASKED:
			host_friends_asked.erase(sd->status.account_id);
			clif_displaymessage(sd->fd, msg_txt(sd, 3));
			break;
		case TELL_CHANNEL_KICK: clif_displaymessage(sd->fd, msg_txt(sd, 3)); break;
		case TELL_PARTY_ASKED: clif_party_invite_reply(*sd, "", PARTY_REPLY_OFFLINE); break;
		case TELL_CHANNEL_BAN:
			safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 1464), RFIFOCP(char_fd, 40));
			clif_displaymessage(sd->fd, output);
			break;
	}
}

// Friends, who may be on different maps. Both names must fit for an answer to
// count: who asks remembers whom, and who is asked by whom.
std::unordered_map<int32, std::string> host_friends_asked;
int32 host_friend_place(const map_session_data* sd, int32 char_id) {
	int32 i;
	ARR_FIND(0, MAX_FRIENDS, i, sd->status.friends[i].char_id == char_id);
	return i;
}
void host_friend_result(const map_session_data* sd, int32 account_id, int32 char_id, const char* name, int32 type) {
	WFIFOHEAD(sd->fd, packet_len(0x209));
	WFIFOW(sd->fd, 0) = 0x209;
	WFIFOW(sd->fd, 2) = type;
	WFIFOL(sd->fd, 4) = account_id;
	WFIFOL(sd->fd, 8) = char_id;
	safestrncpy(WFIFOCP(sd->fd, 12), name, NAME_LENGTH);
	WFIFOSET(sd->fd, packet_len(0x209));
}
bool host_friend_add(map_session_data* sd, int32 account_id, int32 char_id, const char* name) {
	if (host_friend_place(sd, char_id) < MAX_FRIENDS)
		return true;
	int32 i = host_friend_place(sd, 0);
	host_friend_result(sd, account_id, char_id, name, i < MAX_FRIENDS ? 0 : 2);
	if (i == MAX_FRIENDS)
		return false;
	sd->status.friends[i].account_id = account_id;
	sd->status.friends[i].char_id = char_id;
	safestrncpy(sd->status.friends[i].name, name, NAME_LENGTH);
	achievement_update_objective(sd, AG_ADD_FRIEND, 1, i + 1);
	clif_friendslist_toggle(*sd, sd->status.friends[i], true);
	return true;
}
void clif_parse_FriendsListAdd(int32 fd, map_session_data* sd) {
	char name[NAME_LENGTH];
	safestrncpy(name, RFIFOCP(fd, packet_db[RFIFOW(fd, 0)].pos[0]), NAME_LENGTH);
	if (name[0] == '\0' || strcmpi(name, sd->status.name) == 0)
		return;
	if (host_friend_place(sd, 0) == MAX_FRIENDS) {
		host_friend_result(sd, 0, 0, name, 2);
		return;
	}
	for (int32 i = 0; i < MAX_FRIENDS && sd->status.friends[i].char_id != 0; i++) {
		if (strcmpi(sd->status.friends[i].name, name) == 0) {
			clif_displaymessage(fd, msg_txt(sd, 671));
			return;
		}
	}
	host_friends_asked[sd->status.account_id] = name;
	map_session_data* other = map_nick2sd(name, false);
	if (other != nullptr)
		host_friend_asked(other, sd->status.account_id, sd->status.char_id, sd->status.name);
	else
		host_tell(sd, 0, name, TELL_FRIEND_ASKED, 0, "");
}
void host_friend_asked(map_session_data* sd, int32 account_id, int32 char_id, const char* name) {
	if (sd->state.noask) {
		char output[CHAT_SIZE_MAX];
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 398), name);
		clif_displaymessage(sd->fd, output);
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 399), sd->status.name);
		host_say_to(sd, account_id, char_id, output);
		return;
	}
	sd->friend_req = char_id;
	clif_friendlist_req(sd, account_id, char_id, name);
}
void host_say_to(const map_session_data* from, int32 account_id, int32 char_id, const char* text) {
	map_session_data* sd = map_id2sd(account_id);
	if (sd != nullptr)
		clif_displaymessage(sd->fd, text);
	else
		host_tell(from, char_id, "", TELL_TEXT, 0, text);
}
void clif_parse_FriendsListReply(int32 fd, map_session_data* sd) {
	struct s_packet_db* info = &packet_db[RFIFOW(fd, 0)];
	int32 account_id = RFIFOL(fd, info->pos[0]);
	int32 char_id = RFIFOL(fd, info->pos[1]);
	bool yes = RFIFOL(fd, info->pos[2]) != 0;
	if (char_id == 0 || sd->friend_req != char_id)
		return;
	sd->friend_req = 0;
	map_session_data* other = map_id2sd(account_id);
	if (other == nullptr)
		host_tell(sd, char_id, "", TELL_FRIEND_ANSWER, yes, "");
	else if (other->status.char_id == char_id)
		host_friend_answer(other, sd->status.account_id, sd->status.char_id, sd->status.name, yes);
}
// The answer to the one who asked.
void host_friend_answer(map_session_data* sd, int32 account_id, int32 char_id, const char* name, bool yes) {
	auto asked = host_friends_asked.find(sd->status.account_id);
	if (asked == host_friends_asked.end() || strcmpi(asked->second.c_str(), name) != 0)
		return;
	host_friends_asked.erase(sd->status.account_id);
	if (!yes)
		host_friend_result(sd, account_id, char_id, name, 1);
	else if (host_friend_add(sd, account_id, char_id, name) && battle_config.friend_auto_add) {
		map_session_data* other = map_id2sd(account_id);
		if (other != nullptr)
			host_friend_add(other, sd->status.account_id, sd->status.char_id, sd->status.name);
		else
			host_tell(sd, char_id, "", TELL_FRIEND_MADE, 0, "");
	}
}
void host_friend_gone(map_session_data* sd, int32 account_id, int32 char_id) {
	int32 i = host_friend_place(sd, char_id);
	if (char_id == 0 || i == MAX_FRIENDS)
		return;
	for (int32 j = i + 1; j < MAX_FRIENDS; j++)
		memcpy(&sd->status.friends[j - 1], &sd->status.friends[j], sizeof(struct s_friend));
	memset(&sd->status.friends[MAX_FRIENDS - 1], 0, sizeof(struct s_friend));
	WFIFOHEAD(sd->fd, packet_len(0x20a));
	WFIFOW(sd->fd, 0) = 0x20a;
	WFIFOL(sd->fd, 2) = account_id;
	WFIFOL(sd->fd, 6) = char_id;
	WFIFOSET(sd->fd, packet_len(0x20a));
}
void clif_parse_FriendsListRemove(int32 fd, map_session_data* sd) {
	struct s_packet_db* info = &packet_db[RFIFOW(fd, 0)];
	int32 account_id = RFIFOL(fd, info->pos[0]);
	int32 char_id = RFIFOL(fd, info->pos[1]);
	int32 i = host_friend_place(sd, char_id);
	if (char_id == 0 || i == MAX_FRIENDS || sd->status.friends[i].account_id != account_id) {
		clif_displaymessage(fd, msg_txt(sd, 672));
		return;
	}
	map_session_data* other = map_id2sd(account_id);
	if (other != nullptr && other->status.char_id == char_id)
		host_friend_gone(other, sd->status.account_id, sd->status.char_id);
	else
		// The hub keeps it for those who are offline.
		host_tell(sd, char_id, "", TELL_FRIEND_GONE, 0, "");
	host_friend_gone(sd, account_id, char_id);
	clif_displaymessage(fd, msg_txt(sd, 674));
}

// Invitations by name to players on other maps. First what depends on who
// invites, then on the other map what depends on the invited. By the time of
// the answer that map has got to know the party or guild.
std::unordered_map<int32, int32> host_inviters;
void clif_parse_PartyInvite2(int32 fd, map_session_data* sd) {
	const PACKET_CZ_PARTY_JOIN_REQ* p = reinterpret_cast<PACKET_CZ_PARTY_JOIN_REQ*>(RFIFOP(fd, 0));
	char name[NAME_LENGTH];
	safestrncpy(name, p->name, NAME_LENGTH);
	map_session_data* other = map_nick2sd(name, false);
	struct party_data* party = party_search(sd->status.party_id);
	if (other != nullptr || party == nullptr) {
		party_invite(*sd, other);
		return;
	}
	int32 i;
	ARR_FIND(0, MAX_PARTY, i, party->data[i].sd == sd);
	if (i == MAX_PARTY || !party->party.member[i].leader)
		clif_displaymessage(sd->fd, msg_txt(sd, 282));
	else if (map_getmapflag(sd->m, MF_PARTYLOCK))
		clif_displaymessage(sd->fd, msg_txt(sd, 227));
	else if (party->instance_id > 0 && battle_config.instance_block_invite)
		clif_party_invite_reply(*sd, "", PARTY_REPLY_MEMORIALDUNGEON);
	else if (!pc_has_permission(sd, PC_PERM_PARTY))
		clif_displaymessage(sd->fd, msg_txt(sd, 81));
	else {
		ARR_FIND(0, MAX_PARTY, i, party->party.member[i].account_id == 0);
		if (i == MAX_PARTY)
			clif_party_invite_reply(*sd, name, PARTY_REPLY_FULL);
		else
			host_tell(sd, 0, name, TELL_PARTY_ASKED, party->party.party_id, party->party.name);
	}
}
void host_party_asked(map_session_data* sd, int32 account_id, int32 char_id, const char* from, int32 party_id, const char* name) {
	enum e_party_invite_reply refused = PARTY_REPLY_ACCEPTED;
	if (sd->status.disable_partyinvite || sd->state.noask)
		refused = PARTY_REPLY_JOINMSG_REFUSE;
	else if (!pc_has_permission(sd, PC_PERM_PARTY))
		refused = PARTY_REPLY_REJECTED;
	else if (sd->status.party_id > 0 || sd->party_invite > 0)
		refused = PARTY_REPLY_JOIN_OTHER_PARTY;
	else if (!battle_config.invite_request_check && (sd->guild_invite > 0 || sd->state.trading || sd->adopt_invite))
		refused = PARTY_REPLY_JOIN_OTHER_PARTY;
	if (refused != PARTY_REPLY_ACCEPTED) {
		host_tell(sd, char_id, "", TELL_PARTY_ANSWER, refused, "");
		return;
	}
	if (party_search(party_id) == nullptr)
		party_request_info(party_id, sd->status.char_id);
	sd->party_invite = party_id;
	sd->party_invite_account = account_id;
	host_inviters[account_id] = char_id;
	PACKET_ZC_PARTY_JOIN_REQ p = {};
	p.PacketType = HEADER_ZC_PARTY_JOIN_REQ;
	p.GRID = party_id;
	safestrncpy(p.groupName, name, sizeof(p.groupName));
	clif_send(&p, sizeof(p), sd, SELF);
}
void host_answer_inviter(const map_session_data* sd, int32 account_id, int32 what, int32 value) {
	if (account_id != 0 && map_id2sd(account_id) == nullptr && host_inviters[account_id] != 0)
		host_tell(sd, host_inviters[account_id], "", what, value, "");
	host_inviters.erase(account_id);
}
bool party_reply_invite(map_session_data& sd, int32 party_id, int32 flag) {
	int32 from = sd.party_invite == party_id && sd.status.party_id == 0 ? sd.party_invite_account : 0;
	struct party_data* party = party_search(party_id);
	if (from != 0 && flag == 1 && party != nullptr && battle_config.block_account_in_same_party) {
		int32 i;
		ARR_FIND(0, MAX_PARTY, i, party->party.member[i].account_id == sd.status.account_id);
		if (i < MAX_PARTY) {
			sd.party_invite = 0;
			sd.party_invite_account = 0;
			host_answer_inviter(&sd, from, TELL_PARTY_ANSWER, PARTY_REPLY_DUAL);
			return false;
		}
	}
	bool joins = original_party_reply_invite(sd, party_id, flag);
	if (!joins && from != 0)
		host_answer_inviter(&sd, from, TELL_PARTY_ANSWER, PARTY_REPLY_REJECTED);
	return joins;
}
int32 party_member_added(int32 party_id, uint32 account_id, uint32 char_id, int32 flag) {
	map_session_data* sd = map_id2sd(account_id);
	int32 from = sd != nullptr && sd->party_joining ? sd->party_invite_account : 0;
	int32 result = original_party_member_added(party_id, account_id, char_id, flag);
	if (from != 0)
		host_answer_inviter(sd, from, TELL_PARTY_ANSWER, flag ? PARTY_REPLY_FULL : PARTY_REPLY_ACCEPTED);
	return result;
}
void clif_parse_GuildInvite2(int32 fd, map_session_data* sd) {
	const PACKET_CZ_REQ_JOIN_GUILD2* p = reinterpret_cast<PACKET_CZ_REQ_JOIN_GUILD2*>(RFIFOP(fd, 0));
	char name[NAME_LENGTH];
	safestrncpy(name, p->name, NAME_LENGTH);
	map_session_data* other = map_nick2sd(name, false);
	if (other != nullptr) {
		guild_invite(*sd, other);
		return;
	}
	auto g = sd->guild;
	if (g == nullptr || (g->instance_id && battle_config.instance_block_invite) || !guild_has_permission(*sd, GUILD_PERM_INVITE))
		return;
	if (map_getmapflag(sd->m, MF_GUILDLOCK)) {
		clif_displaymessage(sd->fd, msg_txt(sd, 228));
		return;
	}
	int32 i;
	ARR_FIND(0, g->guild.max_member, i, g->guild.member[i].account_id == 0);
	if (i == g->guild.max_member)
		clif_guild_inviteack(*sd, 3);
	else
		host_tell(sd, 0, name, TELL_GUILD_ASKED, g->guild.guild_id, g->guild.name);
}
void host_guild_asked(map_session_data* sd, int32 char_id, int32 account_id, int32 guild_id, const char* name) {
	bool busy = !battle_config.invite_request_check && (sd->party_invite > 0 || sd->state.trading || sd->adopt_invite);
	if (busy || sd->state.noask || sd->clan || sd->status.guild_id > 0 || sd->guild_invite > 0 || map_flag_gvg2(sd->m)) {
		host_tell(sd, char_id, "", TELL_GUILD_ANSWER, 0, "");
		return;
	}
	if (guild_search(guild_id) == nullptr)
		guild_request_info(guild_id);
	sd->guild_invite = guild_id;
	sd->guild_invite_account = account_id;
	host_inviters[account_id] = char_id;
	PACKET_ZC_REQ_JOIN_GUILD p = {};
	p.packetType = HEADER_ZC_REQ_JOIN_GUILD;
	p.guild_id = guild_id;
	safestrncpy(p.guild_name, name, sizeof(p.guild_name));
	clif_send(&p, sizeof(p), sd, SELF);
}
bool guild_reply_invite(map_session_data& sd, int32 guild_id, int32 flag) {
	int32 from = sd.guild_invite == guild_id ? sd.guild_invite_account : 0;
	bool result = original_guild_reply_invite(sd, guild_id, flag);
	// Otherwise it waits for the hub.
	if (from != 0 && sd.guild_invite == 0)
		host_answer_inviter(&sd, from, TELL_GUILD_ANSWER, result && flag == 1 && sd.status.guild_id == 0 ? 3 : 1);
	return result;
}
int32 guild_member_added(int32 guild_id, uint32 account_id, uint32 char_id, int32 flag) {
	map_session_data* sd = map_id2sd(account_id);
	int32 from = sd != nullptr && sd->guild_invite != 0 ? sd->guild_invite_account : 0;
	int32 result = original_guild_member_added(guild_id, account_id, char_id, flag);
	if (from != 0)
		host_answer_inviter(sd, from, TELL_GUILD_ANSWER, flag == 1 ? 3 : 2);
	return result;
}

// Guild leaders call their members from other maps as well.
bool clif_skill_nodamage(const block_list* src, const block_list& dst, uint16 skill_id, int32 heal, bool success) {
	if (skill_id == GD_EMERGENCYCALL || skill_id == GD_ITEMEMERGENCYCALL)
		host_call_guild(src, skill_id, heal);
	return original_clif_skill_nodamage(src, dst, skill_id, heal, success);
}
void host_call_guild(const block_list* src, uint16 skill_id, int32 skill_lv) {
	auto g = guild_search(status_get_guild_id(src));
	if (g == nullptr)
		return;
	const int32 dx[9] = { -1, 1, 0, 0, -1, 1, -1, 1, 0 };
	const int32 dy[9] = { 0, 0, 1, -1, 1, -1, -1, 1, 0 };
	int32 closed = 0;
	for (int32 i = 0; i < 9; i++) {
		if (map_getcell(src->m, src->x + dx[i], src->y + dy[i], CELL_CHKNOREACH))
			closed |= 1 << i;
	}
	// The item calls only some; those here come first.
	std::string who = "";
	if (skill_id == GD_ITEMEMERGENCYCALL) {
		int32 left = skill_lv == 1 ? 7 : skill_lv == 2 ? 12 : 20;
		for (int32 i = 0; i < g->guild.max_member; i++) {
			if (g->guild.member[i].sd != nullptr && g->guild.member[i].sd != src)
				left--;
		}
		who = " ";
		for (int32 i = 0; i < g->guild.max_member && left > 0; i++) {
			if (g->guild.member[i].online && g->guild.member[i].sd == nullptr) {
				who += std::to_string(g->guild.member[i].char_id) + " ";
				left--;
			}
		}
	}
	host_everywhere("host_called", g->guild.guild_id, map_id2index(src->m), src->x | (src->y << 16), closed, who.c_str());
}
void host_called(int32 guild_id, int32 mapindex, int32 place, int32 closed, const char* text) {
	auto g = guild_search(guild_id);
	if (g == nullptr || map_mapindex2mapid(mapindex) == host_map)
		return;
	const int32 dx[9] = { -1, 1, 0, 0, -1, 1, -1, 1, 0 };
	const int32 dy[9] = { 0, 0, 1, -1, 1, -1, -1, 1, 0 };
	std::string who = text;
	for (int32 i = 0; i < g->guild.max_member; i++) {
		map_session_data* sd = g->guild.member[i].sd;
		if (sd == nullptr || sd->state.autotrade || pc_isdead(sd) || sd->status.disable_call)
			continue;
		if (map_getmapflag(sd->m, MF_NOWARP) && !map_flag_gvg2(sd->m))
			continue;
		if (!who.empty() && who.find(" " + std::to_string(sd->status.char_id) + " ") == std::string::npos)
			continue;
		int32 j = i % 9;
		if (closed & (1 << j))
			j = 8;
		pc_setpos(sd, mapindex, (place & 0xffff) + dx[j], (place >> 16) + dy[j], CLR_RESPAWN);
	}
}
// Once a second where there are players.
void host_second(int32 count) {
	party_send_xy_timer(0, gettick(), 0, 0);
	guild_send_xy_timer(0, gettick(), 0, 0);
	host_bg_second();
	if (count % 10 == 0)
		guild_payexp_timer(0, gettick(), 0, 0);
}
// Walls have names, and all maps know which there are.
bool map_iwall_exist(const char* wall_name) { return strdb_exists(iwall_db, wall_name) || host_ask("wall", 0, 0, wall_name) != 0; }
bool map_iwall_set(int16 m, int16 x, int16 y, int32 size, int8 dir, bool shootable, const char* wall_name) {
	if (!original_map_iwall_set(m, x, y, size, dir, shootable, wall_name))
		return false;
	host_ask("wall", 1, 0, wall_name);
	return true;
}
bool map_iwall_remove(const char* wall_name) {
	// The name is part of what ends here.
	std::string name = wall_name;
	if (!original_map_iwall_remove(wall_name))
		return false;
	host_ask("wall", 2, 0, name.c_str());
	return true;
}
uint32 MakeDWord(uint16 low, uint16 high) { return low | (high << 16); }
uint16 GetWord(uint32 value, int32 index) { return index == 0 ? value & 0xffff : value >> 16; }
bool direction_opposite(enum directions direction) { return (direction + 4) % 8; }
const char* mapindex_getmapname(const char* name, char* out) { return name; }
bool npc_is_hidden_dynamicnpc(npc_data& nd, map_session_data& sd) { return false; }
uint32 clif_cryptKey[3];
npc_data fake_npc;
const char* host_skill_name(int32 id) { return skill_get_name(id); }

// Script commands. Variables are kept by the scripts of the server.
#undef reference_toconstant
#undef reference_toparam
#undef reference_tovariable
#undef reference_getname
#undef reference_getconstant
#undef reference_getparamtype
#define reference_toconstant(data) (false)
#define reference_toparam(data) (false)
#define reference_tovariable(data) (true)
#define reference_getname(data) (get_str(reference_getid(data)))
#define reference_getconstant(data) (0)
#define reference_getparamtype(data) (0)
struct script_state* host_script(int32 player, int32 npc, int32 count) {
	script_state* st = new script_state();
	st->stack = new script_stack();
	st->stack->stack_data = (struct script_data*)aCalloc(count + 64, sizeof(struct script_data));
	st->stack->sp_max = count + 64;
	st->stack->sp = count;
	st->stack->defsp = count;
	st->script = new script_code();
	st->start = 0;
	st->end = count;
	st->state = RUN;
	st->rid = player;
	st->oid = npc;
	map_session_data* sd = map_id2sd(player);
	if (sd != nullptr)
		sd->npc_id = npc;
	return st;
}
void host_script_end(struct script_state* st) {
	aFree(st->stack->stack_data);
	aFree(st->stack);
	aFree(st->script);
	aFree(st);
}
void host_value(struct script_state* st, struct script_data* data) { get_val_(st, data, nullptr); }
std::string host_key(DBMap* db, const char* key) {
	std::string text = key;
	if (db->folds) {
		for (int32 i = 0; i < text.length(); i++)
			text[i] = tolower(text[i]);
	}
	return text;
}
void* strdb_get(DBMap* db, const char* key) {
	auto it = db->texts.find(host_key(db, key));
	if (it == db->texts.end())
		return nullptr;
	return it->second;
}
void strdb_put(DBMap* db, const char* key, void* value) { db->texts[host_key(db, key)] = value; }
void strdb_remove(DBMap* db, const char* key) { db->texts.erase(host_key(db, key)); }
bool strdb_exists(DBMap* db, const char* key) { return db->texts.find(host_key(db, key)) != db->texts.end(); }
DBMap* strdb_alloc(int32 options, uint16 length) { return new DBMap(); }
DBMap* stridb_alloc(int32 options, uint16 length) {
	DBMap* db = new DBMap();
	db->folds = true;
	return db;
}
double distance_math(int32 dx, int32 dy) { return sqrt(dx * dx + dy * dy); }

// Someone who just joined is not on the list yet, and has the lowest rank.
int32 guild_getposition(const map_session_data& sd) {
	if (!sd.guild)
		return -1;
	int32 i = guild_getindex(sd.guild->guild, sd.status.account_id, sd.status.char_id);
	return i < 0 ? MAX_GUILDPOSITION - 1 : sd.guild->guild.member[i].position;
}
// Walks over all players or monsters of this map.
int32 host_gather(block_list* bl, va_list ap) {
	DBIterator* to = va_arg(ap, DBIterator*);
	to->list.push_back(bl);
	return 0;
}
struct s_mapiterator* mapit_alloc(enum e_mapitflags flags, enum bl_type types) {
	struct s_mapiterator* mapit;
	CREATE(mapit, struct s_mapiterator, 1);
	mapit->flags = flags;
	mapit->types = types;
	mapit->dbi = new DBIterator();
	mapit->dbi->at = -1;
	if (types == BL_PC)
		map_foreachpc(host_gather, mapit->dbi);
	else if (types == BL_MOB)
		map_foreachmob(host_gather, mapit->dbi);
	else
		map_foreachinmap(host_gather, host_map, types, mapit->dbi);
	return mapit;
}

// Channels, as rAthena comes with them.
struct host_color { const char* name; uint32 color; };
const struct host_color host_colors[] = {
	{ "Default", 0xffffff }, { "Red", 0xff0000 }, { "Blue", 0x83cfe9 }, { "Orange", 0xe57c00 },
	{ "Cyan", 0x00b89d }, { "Yellow", 0xffff90 }, { "Green", 0x28bf00 }, { "White", 0xffffff },
	{ "Purple", 0xd67fff }, { "LightGreen", 0xb6ff00 }, { "Normal", 0x00ff00 },
};
void host_channel(struct Channel* to, const char* name, const char* alias, const char* color, int32 type) {
	safestrncpy(to->name, name, CHAN_NAME_LENGTH);
	safestrncpy(to->alias, alias, CHAN_NAME_LENGTH);
	to->color = channel_getColor(color);
	to->msg_delay = 1000;
	to->type = (enum Channel_Type)type;
	to->opt = CHAN_OPT_BASE;
}
void host_channels() {
	channel_db = stridb_alloc(0, CHAN_NAME_LENGTH);
	int32 count = ARRAYLENGTH(host_colors);
	CREATE(channel_config.colors, unsigned long, count);
	CREATE(channel_config.colors_name, char*, count);
	for (int32 i = 0; i < count; i++) {
		uint32 color = host_colors[i].color;
		// The client wants blue first.
		channel_config.colors[i] = ((color & 0xff) << 16) | (color & 0xff00) | (color >> 16);
		channel_config.colors_name[i] = host_colors[i].name;
	}
	channel_config.colors_count = count;
	channel_config.private_channel.opt = CHAN_OPT_BASE;
	channel_config.private_channel.color = channel_config.colors[0];
	channel_config.private_channel.delay = 1000;
	channel_config.private_channel.max_member = 1000;
	channel_config.private_channel.allow = 1;
	channel_config.private_channel.ban = 1;
	channel_config.private_channel.kick = 1;
	host_channel(&channel_config.map_tmpl, "map", "[Map]", "Yellow", CHAN_TYPE_MAP);
	host_channel(&channel_config.ally_tmpl, "ally", "[Ally]", "Green", CHAN_TYPE_ALLY);
	struct Channel made{};
	host_channel(&made, "support", "[Support]", "Blue", CHAN_TYPE_PUBLIC);
	channel_create(&made);
	host_channel(&made, "trade", "[Trade]", "LightGreen", CHAN_TYPE_PUBLIC);
	channel_create(&made);
	host_channel(&made, "global", "[Global]", "White", CHAN_TYPE_PUBLIC);
	made.opt &= ~CHAN_OPT_CAN_LEAVE;
	channel_create(&made);
}
void channel_autojoin(map_session_data* sd) {
	char name[CHAN_NAME_LENGTH + 1];
	for (const auto& entry : channel_db->texts) {
		struct Channel* channel = (struct Channel*)entry.second;
		if (channel->pass[0] != '\0' || !(channel->opt & CHAN_OPT_AUTOJOIN) || channel_haspc(channel, sd) == 1)
			continue;
		safesnprintf(name, sizeof(name), "#%s", channel->name);
		channel_pcjoin(sd, name, nullptr);
	}
}
// Players of one channel are on many maps. A channel of players is on all of
// them, and stays until its owner ends it or leaves the game.
struct Channel* channel_create_simple(char* name, char* pass, enum Channel_Type chantype, uint32 owner) {
	struct Channel made{};
	if (chantype == CHAN_TYPE_ALLY) {
		memcpy(&made, &channel_config.ally_tmpl, sizeof(struct Channel));
		made.gid = owner;
	} else if (chantype == CHAN_TYPE_MAP) {
		memcpy(&made, &channel_config.map_tmpl, sizeof(struct Channel));
		made.m = owner;
	} else {
		safestrncpy(made.name, name + 1, CHAN_NAME_LENGTH);
		if (pass != nullptr)
			safestrncpy(made.pass, pass, CHAN_NAME_LENGTH);
		safestrncpy(made.alias, name, CHAN_NAME_LENGTH);
		made.type = chantype;
		made.opt = channel_config.private_channel.opt;
		made.msg_delay = channel_config.private_channel.delay;
		made.color = channel_config.private_channel.color;
		made.char_id = owner;
		host_channel_tell(&made);
	}
	return channel_create(&made);
}
// Tells the other maps how a channel is now, or that there is a new one.
void host_channel_tell(const struct Channel* channel) {
	if (channel == nullptr || (channel->type != CHAN_TYPE_PRIVATE && channel->type != CHAN_TYPE_PUBLIC))
		return;
	std::string text = channel->name;
	text += "\n";
	text += channel->alias;
	text += "\n";
	text += channel->pass;
	text += "\n";
	text += std::to_string(host_map);
	host_everywhere("host_channel_is_all", channel->char_id, channel->color, channel->opt | (channel->type << 8), channel->msg_delay, text.c_str());
}
void host_channel_is_all(int32 owner, int32 color, int32 kind, int32 delay, const char* text) {
	std::string rest = text;
	std::string part[4];
	for (int32 i = 0; i < 4; i++) {
		size_t end = rest.find("\n");
		part[i] = end == std::string::npos ? rest : rest.substr(0, end);
		if (end != std::string::npos)
			rest = rest.substr(end + 1);
	}
	if (atoi(part[3].c_str()) == host_map)
		return;
	struct Channel made{};
	struct Channel* channel = (struct Channel*)strdb_get(channel_db, part[0].c_str());
	bool there = channel != nullptr;
	if (!there)
		channel = &made;
	safestrncpy(channel->name, part[0].c_str(), CHAN_NAME_LENGTH);
	safestrncpy(channel->alias, part[1].c_str(), CHAN_NAME_LENGTH);
	safestrncpy(channel->pass, part[2].c_str(), CHAN_NAME_LENGTH);
	channel->type = (enum Channel_Type)(kind >> 8);
	channel->opt = kind & 0xff;
	channel->msg_delay = delay;
	channel->color = color;
	channel->char_id = owner;
	if (!there)
		channel_create(&made);
}
int32 channel_pcsetopt(map_session_data* sd, char* chname, const char* option, const char* val) {
	int32 result = original_channel_pcsetopt(sd, chname, option, val);
	if (result == 0)
		host_channel_tell(channel_name2channel(chname, sd, 0));
	return result;
}
int32 channel_pccolor(map_session_data* sd, char* chname, char* color) {
	int32 result = original_channel_pccolor(sd, chname, color);
	if (result == 0)
		host_channel_tell(channel_name2channel(chname, sd, 0));
	return result;
}
int32 buildin_channel_create(struct script_state* st) {
	int32 result = buildin_original_channel_create(st);
	host_channel_tell(channel_name2channel((char*)script_getstr(st, 2), nullptr, 0));
	return result;
}
int32 buildin_channel_setopt(struct script_state* st) {
	int32 result = buildin_original_channel_setopt(st);
	host_channel_tell(channel_name2channel((char*)script_getstr(st, 2), nullptr, 0));
	return result;
}
int32 buildin_channel_setcolor(struct script_state* st) {
	int32 result = buildin_original_channel_setcolor(st);
	host_channel_tell(channel_name2channel((char*)script_getstr(st, 2), nullptr, 0));
	return result;
}
int32 buildin_channel_setpass(struct script_state* st) {
	int32 result = buildin_original_channel_setpass(st);
	host_channel_tell(channel_name2channel((char*)script_getstr(st, 2), nullptr, 0));
	return result;
}
int32 buildin_channel_ban(struct script_state* st) {
	int32 result = buildin_original_channel_ban(st);
	struct Channel* channel = channel_name2channel((char*)script_getstr(st, 2), nullptr, 0);
	if (channel != nullptr && idb_exists(channel->banned, script_getnum(st, 3)))
		host_channel_ban_tell(channel->name, script_getnum(st, 3), "", 0);
	return result;
}
int32 buildin_channel_unban(struct script_state* st) {
	int32 result = buildin_original_channel_unban(st);
	struct Channel* channel = channel_name2channel((char*)script_getstr(st, 2), nullptr, 0);
	if (channel != nullptr && !idb_exists(channel->banned, script_getnum(st, 3)))
		host_channel_ban_tell(channel->name, script_getnum(st, 3), "", 1);
	return result;
}
// Every map knows who is banned: 0 is a new one, 1 is free again, 2 all are.
void host_channel_ban_tell(const char* chname, int32 char_id, const char* name, int32 flag) {
	std::string text = chname;
	text += "\n";
	text += name;
	host_everywhere("host_channel_ban_all", char_id, flag, 0, 0, text.c_str());
}
void host_channel_ban_all(int32 char_id, int32 flag, int32 c, int32 d, const char* text) {
	std::string all = text;
	size_t end = all.find("\n");
	struct Channel* channel = (struct Channel*)strdb_get(channel_db, all.substr(0, end).c_str());
	if (channel == nullptr)
		return;
	if (flag == 2)
		db_clear(channel->banned);
	else if (flag == 1)
		idb_remove(channel->banned, char_id);
	else {
		if (!idb_exists(channel->banned, char_id)) {
			struct chan_banentry* entry;
			CREATE(entry, struct chan_banentry, 1);
			entry->char_id = char_id;
			safestrncpy(entry->char_name, all.substr(end + 1).c_str(), NAME_LENGTH);
			idb_put(channel->banned, char_id, entry);
		}
		map_session_data* sd = map_charid2sd(char_id);
		if (sd != nullptr && channel_haspc(channel, sd) == 1)
			channel_clean(channel, sd, 0);
	}
}
// The channel if this player may punish others in it.
struct Channel* host_channel_owned(map_session_data* sd, char* chname, bool allowed, int32 refusal) {
	char output[CHAT_SIZE_MAX];
	if (channel_chk(chname, nullptr, 1)) {
		clif_displaymessage(sd->fd, msg_txt(sd, 1405));
		return nullptr;
	}
	struct Channel* channel = channel_name2channel(chname, sd, 0);
	int32 problem = 0;
	if (channel == nullptr)
		problem = 1407;
	else if (!pc_has_permission(sd, PC_PERM_CHANNEL_ADMIN)) {
		if (channel->char_id != sd->status.char_id)
			problem = 1412;
		else if (!allowed)
			problem = refusal;
	}
	if (problem == 0)
		return channel;
	safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, problem), chname);
	clif_displaymessage(sd->fd, output);
	return nullptr;
}
int32 channel_pcban(map_session_data* sd, char* chname, char* pname, int32 flag) {
	char output[CHAT_SIZE_MAX];
	struct Channel* channel = host_channel_owned(sd, chname, channel_config.private_channel.ban, 765);
	if (channel == nullptr)
		return -1;
	if (flag < 2) {
		map_session_data* other = map_nick2sd(pname, false);
		if (other != nullptr)
			host_channel_ban(other, sd->status.char_id, sd->status.name, channel->name, flag);
		else
			host_tell(sd, 0, pname, TELL_CHANNEL_BAN, flag, channel->name);
		return 0;
	}
	if (!db_size(channel->banned)) {
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 1439), chname);
		clif_displaymessage(sd->fd, output);
		return 0;
	}
	safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, flag == 2 ? 1442 : 1443), flag == 2 ? chname : channel->name);
	clif_displaymessage(sd->fd, output);
	if (flag == 2) {
		host_channel_ban_tell(channel->name, 0, "", 2);
		return 0;
	}
	for (const auto& entry : channel->banned->data) {
		struct chan_banentry* banned = (struct chan_banentry*)entry.second;
		safesnprintf(output, CHAT_SIZE_MAX, "%d: %s", banned->char_id, banned->char_name[0] ? banned->char_name : "****");
		clif_displaymessage(sd->fd, output);
	}
	return 0;
}
// On the map of the one to ban, or not to ban any more.
void host_channel_ban(map_session_data* sd, int32 by, const char* by_name, const char* chname, int32 flag) {
	char output[CHAT_SIZE_MAX];
	struct Channel* channel = (struct Channel*)strdb_get(channel_db, chname);
	if (channel == nullptr)
		return;
	bool banned = channel_haspcbanned(channel, sd) == 1;
	if (pc_has_permission(sd, PC_PERM_CHANNEL_ADMIN))
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 1464), sd->status.name);
	else if (banned == (flag == 0))
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, banned ? 1465 : 1440), sd->status.name);
	else {
		host_channel_ban_tell(channel->name, sd->status.char_id, sd->status.name, flag);
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, flag == 0 ? 1437 : 1441), sd->status.name, channel->alias);
	}
	map_session_data* asker = map_charid2sd(by);
	if (asker != nullptr)
		clif_displaymessage(asker->fd, output);
	else
		host_tell(sd, by, by_name, TELL_TEXT, 0, output);
}
int32 channel_pckick(map_session_data* sd, char* chname, char* pname) {
	char output[CHAT_SIZE_MAX];
	struct Channel* channel = host_channel_owned(sd, chname, channel_config.private_channel.kick, 766);
	if (channel == nullptr)
		return -1;
	if (channel_pc_haschan(sd, channel) < 0) {
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 1425), chname);
		clif_displaymessage(sd->fd, output);
		return -1;
	}
	map_session_data* other = map_nick2sd(pname, false);
	if (other != nullptr)
		host_channel_kick(other, channel->name);
	else if (channel->type == CHAN_TYPE_PRIVATE || channel->type == CHAN_TYPE_PUBLIC)
		host_tell(sd, 0, pname, TELL_CHANNEL_KICK, 0, channel->name);
	else
		clif_displaymessage(sd->fd, msg_txt(sd, 3));
	return 1;
}
void host_channel_kick(map_session_data* sd, const char* chname) {
	char output[CHAT_SIZE_MAX];
	struct Channel* channel = nullptr;
	for (int32 i = 0; i < sd->channel_count; i++) {
		if (strcmpi(sd->channels[i]->name, chname) == 0)
			channel = sd->channels[i];
	}
	if (channel == nullptr)
		return;
	if (channel->opt & CHAN_OPT_ANNOUNCE_LEAVE) {
		safesnprintf(output, CHAT_SIZE_MAX, msg_txt(sd, 768), channel->alias, sd->status.name);
		clif_channel_msg(channel, output, channel->color);
	}
	switch (channel->type) {
		case CHAN_TYPE_ALLY: channel_pcquit(sd, 3); break;
		case CHAN_TYPE_MAP: channel_pcquit(sd, 4); break;
		default: channel_clean(channel, sd, 0);
	}
}
// @channel and @join of game masters.
bool host_channel_command(map_session_data* sd, const char* command, const char* a, const char* b, const char* c, const char* d) {
	char chname[CHAT_SIZE_MAX], other[CHAT_SIZE_MAX], third[CHAT_SIZE_MAX];
	safestrncpy(chname, b, CHAT_SIZE_MAX);
	safestrncpy(other, c, CHAT_SIZE_MAX);
	safestrncpy(third, d, CHAT_SIZE_MAX);
	if (strcmpi(command, "join") == 0) {
		safestrncpy(chname, a, CHAT_SIZE_MAX);
		safestrncpy(other, b, CHAT_SIZE_MAX);
		channel_pcjoin(sd, chname, other);
	} else if (strcmpi(a, "create") == 0)
		channel_pccreate(sd, chname, other);
	else if (strcmpi(a, "delete") == 0)
		channel_pcdelete(sd, chname);
	else if (strcmpi(a, "list") == 0)
		channel_display_list(sd, chname);
	else if (strcmpi(a, "setcolor") == 0)
		channel_pccolor(sd, chname, other);
	else if (strcmpi(a, "leave") == 0)
		channel_pcleave(sd, chname);
	else if (strcmpi(a, "bindto") == 0)
		channel_pcbind(sd, chname);
	else if (strcmpi(a, "unbind") == 0)
		channel_pcunbind(sd);
	else if (strcmpi(a, "ban") == 0)
		channel_pcban(sd, chname, other, 0);
	else if (strcmpi(a, "unban") == 0)
		channel_pcban(sd, chname, other, 1);
	else if (strcmpi(a, "unbanall") == 0)
		channel_pcban(sd, chname, nullptr, 2);
	else if (strcmpi(a, "banlist") == 0)
		channel_pcban(sd, chname, nullptr, 3);
	else if (strcmpi(a, "kick") == 0)
		channel_pckick(sd, chname, other);
	else if (strcmpi(a, "setopt") == 0)
		channel_pcsetopt(sd, chname, other, third);
	else
		return false;
	return true;
}
int32 channel_delete(struct Channel* channel, bool force) {
	if (channel == nullptr)
		return -1;
	if (channel->type == CHAN_TYPE_PUBLIC && !force)
		return -2;
	if (channel->type == CHAN_TYPE_PRIVATE || channel->type == CHAN_TYPE_PUBLIC) {
		host_everywhere("host_channel_gone_all", channel->char_id, 0, 0, 0, channel->name);
		return 0;
	}
	host_channel_empty(channel);
	if (channel->type == CHAN_TYPE_MAP)
		map_getmapdata(channel->m)->channel = nullptr;
	else {
		auto g = guild_search(channel->gid);
		if (g)
			g->channel = nullptr;
	}
	return 0;
}
void host_channel_empty(struct Channel* channel) {
	std::vector<map_session_data*> users;
	for (const auto& entry : channel->users->data)
		users.push_back((map_session_data*)entry.second);
	for (map_session_data* sd : users)
		channel_clean(channel, sd, 1);
}
void host_channel_gone_all(int32 owner, int32 b, int32 c, int32 d, const char* name) {
	std::vector<struct Channel*> gone;
	for (const auto& entry : channel_db->texts) {
		struct Channel* channel = (struct Channel*)entry.second;
		if ((channel->type == CHAN_TYPE_PRIVATE || (channel->type == CHAN_TYPE_PUBLIC && name[0] != '\0')) && channel->char_id == owner && (name[0] == '\0' || strcmpi(name, channel->name) == 0))
			gone.push_back(channel);
	}
	for (struct Channel* channel : gone) {
		host_channel_empty(channel);
		strdb_remove(channel_db, channel->name);
	}
}
int32 channel_clean(struct Channel* channel, map_session_data* sd, int32 flag) {
	if (channel == nullptr || sd == nullptr)
		return -1;
	if (channel == sd->gcbind)
		sd->gcbind = nullptr;
	int32 kept = 0;
	for (int32 i = 0; i < sd->channel_count; i++) {
		if (sd->channels[i] == channel)
			continue;
		sd->channels[kept] = sd->channels[i];
		sd->channel_tick[kept] = sd->channel_tick[i];
		kept++;
	}
	sd->channel_count = kept;
	idb_remove(channel->users, sd->status.char_id);
	if (db_size(channel->users) == 0 && !(flag & 1) && channel->type != CHAN_TYPE_PRIVATE)
		channel_delete(channel, false);
	return 0;
}
// To all in it, or to those of one guild.
void host_channel_users(struct Channel* channel, const char* msg, uint32 color, int32 guild_id) {
	unsigned char buf[CHAT_SIZE_MAX];
	int32 len = strlen(msg) + 1;
	if (len > sizeof(buf) - 12)
		len = sizeof(buf) - 12;
	WBUFW(buf, 0) = 0x2C1;
	WBUFW(buf, 2) = len + 12;
	WBUFL(buf, 4) = 0;
	WBUFL(buf, 8) = color;
	safestrncpy(WBUFCP(buf, 12), msg, len);
	for (const auto& entry : channel->users->data) {
		map_session_data* sd = (map_session_data*)entry.second;
		if (guild_id == 0 || sd->status.guild_id == guild_id)
			clif_send(buf, len + 12, sd, SELF);
	}
}
void clif_channel_msg(struct Channel* channel, const char* msg, unsigned long color) {
	if (channel == nullptr || msg == nullptr)
		return;
	host_channel_users(channel, msg, color, 0);
	if (channel->type == CHAN_TYPE_MAP)
		return;
	std::string text = channel->type == CHAN_TYPE_ALLY ? "" : channel->name;
	text += "\n";
	text += msg;
	host_everywhere("host_channel_said", host_map, color, channel->type == CHAN_TYPE_ALLY ? channel->gid : 0, 0, text.c_str());
}
// Allies need not know the guild that speaks, only that they are its allies.
void host_ally_said(int32 color, int32 guild_id, const char* message) {
	for (const auto& pair : guild_db) {
		std::shared_ptr<MapGuild> g = pair.second;
		bool hears = pair.first == guild_id;
		for (int32 i = 0; i < MAX_GUILDALLIANCE && !hears; i++)
			hears = g->guild.alliance[i].guild_id == guild_id && g->guild.alliance[i].opposition == 0;
		if (hears && g->channel != nullptr)
			host_channel_users(g->channel, message, color, pair.first);
	}
}
void host_channel_said(int32 from, int32 color, int32 guild_id, int32 d, const char* text) {
	if (from == host_map)
		return;
	std::string all = text;
	size_t end = all.find("\n");
	struct Channel* channel = nullptr;
	if (guild_id != 0)
		host_ally_said(color, guild_id, all.substr(end + 1).c_str());
	else
		channel = (struct Channel*)strdb_get(channel_db, all.substr(0, end).c_str());
	if (channel != nullptr)
		host_channel_users(channel, all.substr(end + 1).c_str(), color, 0);
}

// What changes hands is written down, so that lost or multiplied items can be
// traced. What players use up or loot is not.
void host_audit(const char* text);
void host_audit_item(const map_session_data* sd, const char* how, int32 amount, const struct item* itm) {
	char text[CHAT_SIZE_MAX];
	safesnprintf(text, sizeof(text), "%s: %s (%d) %+d of item %d, +%d, cards %d %d %d %d, unique %lld, map %d", how, sd->status.name,
		sd->status.char_id, amount, itm->nameid, itm->refine, itm->card[0], itm->card[1], itm->card[2], itm->card[3], itm->unique_id, sd->m);
	host_audit(text);
}
const char* host_way(int32 type) {
	switch (type) {
		case LOG_TYPE_TRADE: return "trade";
		case LOG_TYPE_VENDING: return "shop";
		case LOG_TYPE_BUYING_STORE: return "buying shop";
		case LOG_TYPE_PICKDROP_PLAYER: return "floor";
		case LOG_TYPE_STORAGE: return "storage";
		case LOG_TYPE_GSTORAGE: return "guild storage";
		case LOG_TYPE_MAIL: return "mail";
		case LOG_TYPE_COMMAND: return "command";
		case LOG_TYPE_BANK: return "bank";
	}
	return nullptr;
}
void log_pick_pc(const map_session_data* sd, e_log_pick_type type, int32 amount, const item* itm) {
	const char* way = host_way(type);
	if (way != nullptr && sd != nullptr && itm != nullptr)
		host_audit_item(sd, way, amount, itm);
}
void log_zeny(const map_session_data& target_sd, e_log_pick_type type, uint32 src_id, int32 amount) {
	const char* way = host_way(type);
	if (way == nullptr)
		return;
	char text[CHAT_SIZE_MAX];
	safesnprintf(text, sizeof(text), "%s: %s (%d) %+d zeny, from %d", way, target_sd.status.name, target_sd.status.char_id, amount, src_id);
	host_audit(text);
}
void log_pick_mob(const mob_data* md, e_log_pick_type type, int32 amount, const item* itm) { }
void log_cash(const map_session_data* sd, e_log_pick_type type, e_log_cash_type cash_type, int32 amount) {
	char text[CHAT_SIZE_MAX];
	safesnprintf(text, sizeof(text), "cash: %s (%d) %+d of kind %d", sd->status.name, sd->status.char_id, amount, cash_type);
	host_audit(text);
}
void host_log_npc(const char* name, int32 m, const char* message) {
	char text[CHAT_SIZE_MAX];
	safesnprintf(text, sizeof(text), "npc: %s on %s: %s", name, map_mapid2mapname(m), message);
	host_audit(text);
}
void log_npc(map_session_data* sd, const char* message) { host_log_npc(sd->status.name, sd->m, message); }
void log_chat(e_log_chat_type type, int32 type_id, int32 src_charid, int32 src_accid, const char* map, int32 x, int32 y, const char* dst_charname, const char* message) { }
void log_feeding(const map_session_data* sd, e_log_feeding_type type, t_itemid nameid) { }
void log_branch(map_session_data* sd) { }
void log_mvpdrop(const map_session_data* sd, int32 monster_id, t_itemid nameid, t_exp exp) { }

// NPCs belong to the server. It looks itself who steps on one.
int32 npc_event_dequeue(map_session_data* sd, bool free_script_stack) { return 0; }
int32 npc_timerevent_quit(map_session_data* sd) { return 0; }
int32 npc_touch_area_allnpc(map_session_data* sd, int16 m, int16 x, int16 y) { return 0; }
int32 npc_touch_areanpc(map_session_data* sd, int16 m, int16 x, int16 y, npc_data* nd) { return 0; }
int32 npc_touch_areanpc2(mob_data* md) { return 0; }
int32 npc_touchnext_areanpc(map_session_data* sd, bool leavemap) { return 0; }
int32 npc_check_areanpc(int32 flag, int16 m, int16 x, int16 y, int16 range) { return 0; }
void npc_setcells(npc_data* nd) { }
int32 npc_remove_map(npc_data* nd) { return 0; }
int32 npc_unload(npc_data* nd, bool single) { return 0; }
void npc_read_event_script(void) { }
// Its table would be made for each map; everybody copies what this returns.
struct view_data host_npc_view;
struct view_data* npc_get_viewdata(int32 class_) {
	if (!npcdb_checkid(class_))
		return nullptr;
	memset(&host_npc_view, 0, sizeof(host_npc_view));
	host_npc_view.look[LOOK_BASE] = class_;
	return &host_npc_view;
}
bool host_npc_listens(const char* name);
// Of all NPCs only shops are here, and only those that somebody used.
void host_tell_stock(npc_data* nd);
npc_data* host_shop(int32 id, int32 kind, const char* name, const char* exname, int32 m, int32 class_, const char* currency, bool discount) {
	npc_data* nd = new npc_data();
	const npc_subtype kinds[] = { NPCTYPE_SHOP, NPCTYPE_CASHSHOP, NPCTYPE_ITEMSHOP, NPCTYPE_POINTSHOP, NPCTYPE_MARKETSHOP, NPCTYPE_BARTER };
	nd->id = id;
	nd->type = BL_NPC;
	nd->subtype = kinds[kind];
	nd->m = m;
	nd->class_ = class_;
	safestrncpy(nd->name, name, sizeof(nd->name));
	safestrncpy(nd->exname, exname, sizeof(nd->exname));
	host_npc_unit(nd);
	if (nd->subtype == NPCTYPE_BARTER) {
		std::shared_ptr<s_npc_barter> barter = barter_db.find(nd->exname);
		if (barter != nullptr)
			nd->u.barter.extended = host_is_extended(barter);
		return nd;
	}
	nd->u.shop.discount = discount;
	if (nd->subtype == NPCTYPE_ITEMSHOP)
		nd->u.shop.itemshop_nameid = atoi(currency);
	else if (nd->subtype == NPCTYPE_POINTSHOP)
		safestrncpy(nd->u.shop.pointshop_str, currency, sizeof(nd->u.shop.pointshop_str));
	return nd;
}
// Zeny, refined items and several items for one need the newer window.
bool host_is_extended(std::shared_ptr<s_npc_barter> barter) {
	for (const auto& pair : barter->items) {
		if (pair.second->price > 0 || pair.second->refine > 0 || pair.second->requirements.size() != 1)
			return true;
		for (const auto& requirement : pair.second->requirements) {
			if (requirement.second->refine >= 0)
				return true;
		}
	}
	return false;
}
void host_shop_empty(npc_data* nd, int32 count) {
	if (nd->subtype == NPCTYPE_BARTER)
		return;
	nd->u.shop.count = 0;
	RECREATE(nd->u.shop.shop_item, struct npc_item_list, count);
}
void host_shop_ware(npc_data* nd, int32 nameid, int32 value, int32 qty, int32 flag) {
	if (nd->subtype == NPCTYPE_BARTER) {
		std::shared_ptr<s_npc_barter> barter = barter_db.find(nd->exname);
		std::shared_ptr<s_npc_barter_item> ware = barter != nullptr ? util::map_find(barter->items, (uint16)nameid) : nullptr;
		if (ware != nullptr && ware->stockLimited)
			ware->stock = qty;
		return;
	}
	std::shared_ptr<item_data> id = item_db.find(nameid);
	if (id == nullptr)
		return;
	if (value < 0)
		value = nd->subtype == NPCTYPE_SHOP || nd->subtype == NPCTYPE_MARKETSHOP ? id->value_buy : 0;
	struct npc_item_list* ware = &nd->u.shop.shop_item[nd->u.shop.count];
	ware->nameid = nameid;
	ware->value = value;
	ware->qty = qty;
	ware->flag = flag;
	nd->u.shop.count++;
}
// Place in the list and what is left, one after the other.
std::vector<int32> host_barter_stock(npc_data* nd) {
	std::vector<int32> all;
	std::shared_ptr<s_npc_barter> barter = barter_db.find(nd->exname);
	if (barter != nullptr) {
		for (const auto& pair : barter->items) {
			if (pair.second->stockLimited) {
				all.push_back(pair.second->index);
				all.push_back(pair.second->stock);
			}
		}
	}
	return all;
}
// The server puts them on their maps.
void BarterDatabase::loadingFinished() { }
void npc_market_tosql(const char* exname, struct npc_item_list* list) { }
void npc_market_delfromsql_(const char* exname, t_itemid nameid, bool clear) { }
// The goods and who bought them are written together.
void host_sold(map_session_data* sd) {
	npc_data* nd = map_id2nd(sd->npc_shopid);
	if (nd != nullptr)
		host_tell_stock(nd);
	chrif_save(sd, CSAVE_NORMAL);
}
e_purchase_result npc_buylist(map_session_data* sd, std::vector<s_npc_buy_list>& item_list) {
	npc_data* nd = map_id2nd(sd->npc_shopid);
	e_purchase_result result = original_npc_buylist(sd, item_list);
	if (nd != nullptr && nd->subtype == NPCTYPE_MARKETSHOP)
		host_sold(sd);
	return result;
}
// rAthena multiplies what the client says without looking whether it still fits.
int32 npc_cashshop_buylist(map_session_data* sd, int32 points, std::vector<s_npc_buy_list>& item_list) {
	npc_data* nd = map_id2nd(sd->npc_shopid);
	if (points < 0)
		return ERROR_TYPE_MONEY;
	int64 total = 0;
	if (nd != nullptr) {
		for (int32 i = 0; i < item_list.size(); i++) {
			for (int32 j = 0; j < nd->u.shop.count; j++) {
				if (nd->u.shop.shop_item[j].nameid == item_list[i].nameid)
					total += (int64)nd->u.shop.shop_item[j].value * item_list[i].qty;
			}
		}
	}
	if (total > INT_MAX)
		return ERROR_TYPE_MONEY;
	return original_npc_cashshop_buylist(sd, points, item_list);
}
e_purchase_result npc_barter_purchase(map_session_data& sd, std::shared_ptr<s_npc_barter> barter, std::vector<s_barter_purchase>& purchases) {
	bool limited = false;
	for (s_barter_purchase& purchase : purchases) {
		if (purchase.amount < 1 || purchase.amount > MAX_AMOUNT)
			return e_purchase_result::PURCHASE_FAIL_COUNT;
		if ((uint64)purchase.item->price * purchase.amount > MAX_ZENY)
			return e_purchase_result::PURCHASE_FAIL_MONEY;
		limited = limited || purchase.item->stockLimited;
	}
	e_purchase_result result = original_npc_barter_purchase(sd, barter, purchases);
	if (limited)
		host_sold(&sd);
	return result;
}
// Whether the server may do what rAthena would ask itself.
bool host_may(map_session_data* sd, int32 what, int32 index) {
	if (!pc_cant_act2(sd) && !(what == 1 ? sd->sc.cant.drop : what == 2 && sd->chatID))
		return true;
	switch (what) {
		case 1: clif_dropitem(*sd, index, 0); break;
		case 2: clif_additem(sd, 0, 0, 6); break;
		default: clif_msg(*sd, MSI_BUSY);
	}
	return false;
}
// Words to "NPC:name" are for the NPC, in parts between which there is a #.
void clif_parse_WisMessage(int32 fd, map_session_data* sd) {
	char target[NAME_LENGTH], message[CHAT_SIZE_MAX], output[CHAT_SIZE_MAX + NAME_LENGTH * 2], name[NAME_LENGTH];
	safestrncpy(target, RFIFOCP(fd, 4), NAME_LENGTH);
	safestrncpy(name, RFIFOCP(fd, 8), NAME_LENGTH - 4);
	if (strncasecmp(target, "NPC:", 4) != 0 || !host_npc_listens(name)) {
		original_clif_parse_WisMessage(fd, sd);
		return;
	}
	if (!clif_process_message(sd, true, target, message, output))
		return;
	std::string rest = message;
	for (int32 i = 0; i < 10; i++) {
		size_t end = i < 9 ? rest.find("#") : std::string::npos;
		std::string part = end == std::string::npos ? rest : rest.substr(0, end);
		rest = end == std::string::npos ? "" : rest.substr(end + 1);
		char variable[NAME_LENGTH];
		safesnprintf(variable, sizeof(variable), "@whispervar%d$", i);
		set_var_str(sd, variable, part.c_str());
	}
	std::string event = name;
	event += "::OnWhisperGlobal";
	npc_event(sd, event.c_str(), 0);
}
int32 npc_isnear_sub(block_list* bl, va_list args) { return 0; }

// Free points above the price would come back as cash.
int32 original_pc_paycash(map_session_data* sd, int32 price, int32 points, e_log_pick_type type);
int32 pc_paycash(map_session_data* sd, int32 price, int32 points, e_log_pick_type type) {
	if (price < 0 || points < 0 || points > price)
		return -1;
	return original_pc_paycash(sd, price, points, type);
}
// Only at a stylist, and what was paid is saved before a letter brings the hat.
void original_clif_parse_stylist_buy(int32 fd, map_session_data* sd);
void clif_parse_stylist_buy(int32 fd, map_session_data* sd) {
	if (!sd->state.stylist_open)
		return;
	original_clif_parse_stylist_buy(fd, sd);
	chrif_save(sd, CSAVE_NORMAL);
}

// Lists inside of a list, which rAthena writes over its own packet.
void clif_barter_extended_open(map_session_data& sd, npc_data& nd) {
	if (nd.subtype != NPCTYPE_BARTER || !nd.u.barter.extended || sd.state.barter_extended_open)
		return;
	std::shared_ptr<s_npc_barter> barter = barter_db.find(nd.exname);
	if (barter == nullptr)
		return;
	sd.state.barter_extended_open = true;
	uint8 data[8];
	int32 at = 8, count = 0;
	for (const auto& pair : barter->items) {
		std::shared_ptr<s_npc_barter_item> item = pair.second;
		std::shared_ptr<item_data> id = item_db.find(item->nameid);
		if (id == nullptr)
			continue;
		WBUFL(data, at) = client_nameid(id->nameid);
		WBUFW(data, at + 4) = itemtype(id->nameid);
		WBUFL(data, at + 6) = item->stockLimited ? item->stock : -1;
		WBUFL(data, at + 10) = id->weight;
		WBUFL(data, at + 14) = item->index;
		WBUFL(data, at + 18) = item->price;
		WBUFW(data, at + 22) = id->look;
		WBUFL(data, at + 24) = pc_equippoint_sub(&sd, id.get());
		WBUFL(data, at + 28) = item->requirements.size();
		WBUFL(data, at + 32) = item->refine;
		at += 36;
		for (const auto& need : item->requirements) {
			WBUFL(data, at) = need.second->nameid;
			WBUFW(data, at + 4) = need.second->refine >= 0 ? need.second->refine : 0;
			WBUFL(data, at + 6) = need.second->amount;
			WBUFW(data, at + 10) = itemtype(need.second->nameid);
			at += 12;
		}
		count++;
	}
	WBUFW(data, 0) = 0xb79;
	WBUFW(data, 2) = at;
	WBUFL(data, 4) = count;
	clif_send(data, at, &sd, SELF);
}

// Shops of players are written down only while their owner is away.
struct host_trade_ware { uint32 nameid; int32 index, amount; uint32 price; };
struct host_trade {
	uint32 account_id;
	char title[MESSAGE_SIZE];
	bool buys, sits;
	int32 limit, dir, head_dir;
	std::vector<struct host_trade_ware> wares;
};
void host_forget_trade(uint32 char_id);
bool host_recall_trade(uint32 char_id, struct host_trade* trade);
void host_note_trade(map_session_data* sd) {
	if (!sd->state.vending && !sd->state.buyingstore) {
		host_forget_trade(sd->status.char_id);
		return;
	}
	struct host_trade trade;
	trade.account_id = sd->status.account_id;
	safestrncpy(trade.title, sd->message, MESSAGE_SIZE);
	trade.buys = sd->state.buyingstore;
	trade.sits = pc_issit(sd);
	trade.dir = sd->ud.dir;
	trade.head_dir = sd->head_dir;
	if (sd->state.buyingstore)
		trade.limit = sd->buyingstore.zenylimit;
	int32 count = sd->state.buyingstore ? sd->buyingstore.slots : sd->vend_num;
	for (int32 i = 0; i < count; i++) {
		struct host_trade_ware ware;
		if (sd->state.buyingstore) {
			ware.nameid = sd->buyingstore.items[i].nameid;
			ware.amount = sd->buyingstore.items[i].amount;
			ware.price = sd->buyingstore.items[i].price;
		} else {
			ware.index = sd->vending[i].index;
			ware.nameid = sd->cart.u.items_cart[ware.index].nameid;
			ware.amount = sd->vending[i].amount;
			ware.price = sd->vending[i].value;
		}
		if (ware.amount > 0)
			trade.wares.push_back(ware);
	}
	host_record("autotrade", sd->status.char_id, &trade);
}
bool host_autotrade(map_session_data* sd, int32 timeout) {
	if (map_getmapflag(sd->m, MF_AUTOTRADE) != battle_config.autotrade_mapflag)
		clif_displaymessage(sd->fd, msg_txt(sd, 1179));
	else if (pc_isdead(sd))
		clif_displaymessage(sd->fd, msg_txt(sd, 1180));
	else if (!sd->state.vending && !sd->state.buyingstore)
		clif_displaymessage(sd->fd, msg_txt(sd, 549));
	else {
		sd->state.autotrade = 1;
		if (battle_config.autotrade_monsterignore)
			sd->state.block_action |= PCBLOCK_IMMUNE;
		if (battle_config.at_timeout)
			status_change_start(nullptr, sd, SC_AUTOTRADE, 10000, 0, 0, 0, 0, (timeout > 0 ? min(timeout, battle_config.at_timeout) : battle_config.at_timeout) * 60000, SCSTART_NONE);
		channel_pcquit(sd, 0xF);
		chrif_save(sd, CSAVE_AUTOTRADE);
		return true;
	}
	return false;
}
// Before a reload, which takes everyone off the map for a moment.
void host_keep_trade(map_session_data* sd) {
	if (sd->state.vending || sd->state.buyingstore)
		host_note_trade(sd);
}
// Which place of a castle a monster guards (-1 for one that a skill called),
// -2 for the servants of somebody and those who leave soon, or -3.
int32 host_role(mob_data* md) {
	if (md->guardian_data != nullptr && md->guardian_data->number < MAX_GUARDIANS)
		return md->guardian_data->number;
	return md->master_id != 0 || md->deletetimer != INVALID_TIMER || md->special_state.clone ? -2 : -3;
}
// Gives a guardian its place back, with as much life as it had.
void host_post(mob_data* md, int32 number, int32 hp) {
	host_emperium(md);
	if (md->guardian_data == nullptr)
		return;
	md->guardian_data->number = number;
	std::shared_ptr<guild_castle> gc = md->guardian_data->castle;
	if (number >= 0)
		gc->guardian[number].id = md->id;
	else {
		int32 i;
		ARR_FIND(0, gc->temp_guardians_max, i, gc->temp_guardians[i] == 0);
		if (i < gc->temp_guardians_max)
			gc->temp_guardians[i] = md->id;
	}
	auto g = guild_search(gc->guild_id);
	if (g != nullptr)
		md->guardian_data->guardup_lv = guild_checkskill(g->guild, GD_GUARDUP);
	status_calc_mob(md, SCO_FIRST);
	if (hp > 0 && hp < md->status.max_hp)
		status_set_hp(md, hp, 0);
}
void host_reopen(map_session_data* sd, bool stays, bool renewed) {
	struct host_trade trade;
	if (!host_recall_trade(sd->status.char_id, &trade))
		return;
	if (!stays && !renewed) {
		host_forget_trade(sd->status.char_id);
		return;
	}
	int32 count = 0;
	int8 result = 1;
	sd->state.autotrade = stays;
	if (stays && !battle_config.feature_autotrade)
		result = 1;
	else if (trade.buys) {
		struct PACKET_CZ_REQ_OPEN_BUYING_STORE_sub items[MAX_BUYINGSTORE_SLOTS];
		for (int32 i = 0; i < trade.wares.size() && count < MAX_BUYINGSTORE_SLOTS; i++) {
			items[count].itemId = trade.wares[i].nameid;
			items[count].amount = trade.wares[i].amount;
			items[count].price = trade.wares[i].price;
			count++;
		}
		result = buyingstore_setup(sd, count);
		if (result == 0)
			result = buyingstore_create(sd, trade.limit, 1, trade.title, items, count, nullptr);
	} else {
		uint8 data[MAX_VENDING * 8];
		for (int32 i = 0; i < trade.wares.size() && count < MAX_VENDING; i++) {
			const struct host_trade_ware& ware = trade.wares[i];
			if (sd->cart.u.items_cart[ware.index].nameid != ware.nameid)
				continue;
			WBUFW(data, count * 8) = ware.index + 2;
			WBUFW(data, count * 8 + 2) = ware.amount;
			WBUFL(data, count * 8 + 4) = ware.price;
			count++;
		}
		sd->state.prevend = 1;
		result = vending_openvending(*sd, trade.title, data, count, nullptr);
	}
	if (result != 0) {
		if (stays) {
			host_forget_trade(sd->status.char_id);
			map_quit(sd);
		}
		return;
	}
	pc_setdir(sd, trade.dir, trade.head_dir);
	clif_changed_dir(*sd, AREA_WOS);
	if (trade.sits) {
		pc_setsit(sd);
		skill_sit(sd, true);
		clif_sitting(*sd);
	}
	if (!stays)
		return;
	if (battle_config.autotrade_monsterignore)
		sd->state.block_action |= PCBLOCK_IMMUNE;
	chrif_save(sd, CSAVE_AUTOTRADE);
}
// The connection ends first, and that takes the player out of the world.
int32 map_quit(map_session_data* sd) {
	set_eof(sd->fd);
	return 0;
}
int32 Sql_Query(Sql* self, const char* query, ...) { return SQL_SUCCESS; }
int32 Sql_QueryStr(Sql* self, const char* query) { return SQL_SUCCESS; }
int32 Sql_NextRow(Sql* self) { return SQL_NO_DATA; }
void Sql_FreeResult(Sql* self) { }
size_t Sql_EscapeString(Sql* self, char* to, const char* from) { strcpy(to, from); return strlen(from); }


// Asks the server for a number: `what` says which.
int64 host_ask(const char* what, int64 a, int64 b, const char* text);
// The same for a text.
const char* host_text(const char* what, int64 a);

struct tm { int32 tm_sec, tm_min, tm_hour, tm_mday, tm_mon, tm_year, tm_wday, tm_yday; int64 when; };
struct tm* localtime(const time_t* when) {
	static struct tm made;
	made.when = *when;
	made.tm_sec = host_ask("time", *when, 0, "%S");
	made.tm_min = host_ask("time", *when, 0, "%M");
	made.tm_hour = host_ask("time", *when, 0, "%H");
	made.tm_mday = host_ask("time", *when, 0, "%d");
	made.tm_mon = host_ask("time", *when, 0, "%m") - 1;
	made.tm_year = host_ask("time", *when, 0, "%Y") - 1900;
	made.tm_wday = host_ask("time", *when, 0, "%w");
	made.tm_yday = host_ask("time", *when, 0, "%j") - 1;
	return &made;
}
size_t strftime(char* to, size_t size, const char* format, const struct tm* when) {
	return safesnprintf(to, size, "%s", host_text((std::string("time ") + format).c_str(), when->when));
}
void storage_sortitem(struct item* items, uint32 size) {
	if (!battle_config.client_sort_storage)
		return;
	std::vector<struct item> all;
	for (uint32 i = 0; i < size; i++) {
		if (items[i].nameid != 0 && items[i].amount > 0)
			all.push_back(items[i]);
	}
	std::sort(all.begin(), all.end(), [](const struct item& a, const struct item& b) -> bool { return a.nameid < b.nameid; });
	for (uint32 i = 0; i < size; i++) {
		if (i < all.size())
			memcpy(&items[i], &all[i], sizeof(struct item));
		else
			memset(&items[i], 0, sizeof(struct item));
	}
}
