// The parts of rAthena's character server that talk to its database. We keep
// parties, guilds and all else as records: a kind, a number and a struct.
// These come before the original ones and so take their place.
enum { SQL_ERROR = -1, SQL_SUCCESS = 0, SQL_NO_DATA = 100 };
#define CHAR_MAX 127
const char* db_path = "db";
struct CharServ_Config charserv_config;
struct Schema_Config schema_config;
struct mmo_map_server map_server[MAX_MAP_SERVERS];
int32 login_fd;
int32 char_fd;
struct s_person { int32 char_id; int32 account_id; char name[NAME_LENGTH]; int32 class_; int32 level; int32 server; };

// Reads a record into a struct; false if there is none.
bool record_load(const char* kind, int32 id, void* data);
void record_save(const char* kind, int32 id, const void* data);
void record_delete(const char* kind, int32 id);
// A number that no record of this kind has.
int32 record_new(const char* kind);
int32 record_find(const char* kind, const char* name);
void record_list(const char* kind, std::vector<int32>& ids);
bool person_get(int32 char_id, s_person* data);
int32 person_find(const char* name);

void host_config() {
	charserv_config.char_config.char_name_option = 0;
	charserv_config.guild_exp_rate = 100;
	charserv_config.autosave_interval = 10000;
	charserv_config.mail_return_days = 14;
	charserv_config.mail_delete_days = 15;
	charserv_config.mail_retrieve = 1;
	charserv_config.mail_return_empty = 0;
	party_share_level = 15;
}

// What is left of the queries concerns characters, who take care of themselves
// when they come online.
int32 Sql_Query(Sql* self, const char* query, ...) { return SQL_SUCCESS; }
int32 Sql_NextRow(Sql* self) { return SQL_NO_DATA; }
uint64 Sql_NumRows(Sql* self) { return 0; }
void Sql_FreeResult(Sql* self) { }
bool mercenary_owner_fromsql(uint32 char_id, struct mmo_charstatus* status) { return true; }
bool mercenary_owner_tosql(uint32 char_id, struct mmo_charstatus* status) { return true; }
int32 inter_log(const char* fmt, ...) { return 0; }
int32 mapif_parse_accinfo(int32 fd) { return 0; }
int32 mapif_parse_Registry(int32 fd) { return 0; }
int32 mapif_parse_RegistryRequest(int32 fd) { return 0; }
int32 inter_quest_parse_frommap(int32 fd) { return 0; }
bool mapif_parse_itembound_retrieve(int32 fd) { return true; }

// Parties
struct party_data;
int32 inter_party_tosql(struct party* p, int32 flag, int32 index) {
	if (p == nullptr || p->party_id == 0)
		return 0;
	if (flag & PS_BREAK) {
		record_delete("party", p->party_id);
		party_db.erase(p->party_id);
		return 1;
	}
	if (flag & PS_CREATE)
		p->party_id = record_new("party");
	struct party copy;
	memcpy(&copy, p, sizeof(struct party));
	if (flag & PS_DELMEMBER)
		memset(&copy.member[index], 0, sizeof(struct party_member));
	record_save("party", p->party_id, &copy);
	return 1;
}
std::shared_ptr<struct party_data> inter_party_fromsql(int32 party_id) {
	if (party_id <= 0)
		return nullptr;
	std::shared_ptr<struct party_data> p = util::umap_find(party_db, party_id);
	if (p != nullptr)
		return p;
	p = std::make_shared<struct party_data>();
	if (!record_load("party", party_id, &p->party))
		return nullptr;
	for (int32 i = 0; i < MAX_PARTY; i++)
		p->party.member[i].online = 0;
	int_party_calc_state(p);
	party_db[party_id] = p;
	return p;
}
std::shared_ptr<struct party_data> search_partyname(char* str) {
	return inter_party_fromsql(record_find("party", str));
}
// Families share experience at any level; they are kept by the characters.
int32 char_child(int32 parent_id, int32 child_id) { return 0; }
int32 char_family(int32 pl1, int32 pl2, int32 pl3) { return 0; }

// Guilds
int32 inter_guild_removemember_tosql(uint32 char_id) { return 0; }
int32 inter_guild_tosql(mmo_guild& g, int32 flag) {
	if (g.guild_id <= 0 && g.guild_id != -1)
		return 0;
	if (g.guild_id == -1)
		g.guild_id = record_new("guild");
	record_save("guild", g.guild_id, &g);
	return 1;
}
std::shared_ptr<CharGuild> inter_guild_fromsql(int32 guild_id) {
	if (guild_id <= 0)
		return nullptr;
	std::shared_ptr<CharGuild> g = util::umap_find(guild_db, guild_id);
	if (g != nullptr)
		return g;
	g = std::make_shared<CharGuild>();
	if (!record_load("guild", guild_id, &g->guild))
		return nullptr;
	for (int32 i = 0; i < MAX_GUILD; i++)
		g->guild.member[i].online = 0;
	for (int32 i = 0; i < MAX_GUILDSKILL; i++)
		g->guild.skill[i].id = i + GD_SKILLBASE;
	g->guild.connect_member = 0;
	guild_db[guild_id] = g;
	g->save_flag |= GS_REMOVE;
	return g;
}
int32 search_guildname(char* str) { return record_find("guild", str); }
int32 mapif_parse_BreakGuild(int32 fd, int32 guild_id) {
	std::shared_ptr<CharGuild> g = inter_guild_fromsql(guild_id);
	if (g == nullptr)
		return 0;
	std::vector<int32> others;
	for (int32 i = 0; i < MAX_GUILDALLIANCE; i++) {
		if (g->guild.alliance[i].guild_id > 0)
			others.push_back(g->guild.alliance[i].guild_id);
	}
	for (int32 id : others) {
		std::shared_ptr<CharGuild> other = inter_guild_fromsql(id);
		if (other != nullptr) {
			for (int32 i = 0; i < MAX_GUILDALLIANCE; i++) {
				if (other->guild.alliance[i].guild_id == guild_id) {
					other->guild.alliance[i].guild_id = 0;
					other->save_flag |= GS_ALLIANCE;
				}
			}
		}
	}
	record_delete("guild", guild_id);
	record_delete("guild_storage", guild_id);
	record_delete("guild_log", guild_id);
	mapif_guild_broken(guild_id, 0);
	guild_db.erase(guild_id);
	return 0;
}
int32 inter_guildcastle_tosql(std::shared_ptr<struct guild_castle> gc) {
	// The maps have told each other.
	record_save("castle", gc->castle_id, gc.get());
	return 0;
}
std::shared_ptr<struct guild_castle> inter_guildcastle_fromsql(int32 castle_id) {
	std::shared_ptr<struct guild_castle> gc = util::umap_find(castle_db, castle_id);
	if (gc != nullptr)
		return gc;
	gc = std::make_shared<struct guild_castle>();
	record_load("castle", castle_id, gc.get());
	gc->castle_id = castle_id;
	castle_db[castle_id] = gc;
	return gc;
}
// Writes what changed and lets go of guilds nobody is online for.
void host_save() {
	std::vector<int32> gone;
	for (const auto& pair : guild_db) {
		std::shared_ptr<CharGuild> g = pair.second;
		if (g->save_flag & GS_MASK) {
			inter_guild_tosql(g->guild, g->save_flag & GS_MASK);
			g->save_flag &= ~GS_MASK;
		}
		if (g->save_flag == GS_REMOVE)
			gone.push_back(pair.first);
	}
	for (int32 id : gone)
		guild_db.erase(id);
}

// Items of a guild that members who left had with them. They are put into the
// storage when it opens the next time, as far as there is room.
struct host_items { std::vector<struct item> items; };
struct host_due { int32 guild_id; };
enum { BOUND_GONE = 0, BOUND_HERE = 1, BOUND_MISSED = 2 };
void host_bound(int32 fd) {
	int32 guild_id = RFIFOL(fd, 4), char_id = RFIFOL(fd, 8), how = RFIFOL(fd, 12);
	struct s_person person;
	if (how == BOUND_HERE) {
		struct host_items due;
		record_load("guild_due", guild_id, &due);
		for (int32 at = 16; at + sizeof(struct item) <= RFIFOW(fd, 2); at += sizeof(struct item)) {
			struct item item;
			memcpy(&item, RFIFOP(fd, at), sizeof(struct item));
			due.items.push_back(item);
		}
		record_save("guild_due", guild_id, &due);
	} else if (how == BOUND_MISSED || !person_get(char_id, &person) || person.server <= 0) {
		// Taken from them when they come back.
		struct host_due due;
		due.guild_id = guild_id;
		record_save("bound_due", char_id, &due);
	}
}
void host_bound_online(uint32 char_id) {
	struct host_due due;
	struct s_person person;
	if (!record_load("bound_due", char_id, &due) || !person_get(char_id, &person) || person.server <= 0)
		return;
	WFIFOHEAD(person.server, 10);
	WFIFOW(person.server, 0) = 0x3f0a;
	WFIFOL(person.server, 2) = char_id;
	WFIFOL(person.server, 6) = due.guild_id;
	WFIFOSET(person.server, 10);
	record_delete("bound_due", char_id);
}
void host_bound_into(int32 guild_id, struct s_storage* stor, int32 most) {
	struct host_items due;
	if (!record_load("guild_due", guild_id, &due))
		return;
	struct host_items left;
	int32 at = 0;
	for (int32 i = 0; i < due.items.size(); i++) {
		while (at < most && stor->u.items_guild[at].nameid != 0)
			at++;
		if (at < most) {
			memcpy(&stor->u.items_guild[at], &due.items[i], sizeof(struct item));
			stor->amount++;
		} else
			left.items.push_back(due.items[i]);
	}
	if (left.items.size() == due.items.size())
		return;
	stor->id = guild_id;
	record_save("guild_storage", guild_id, stor);
	if (left.items.empty())
		record_delete("guild_due", guild_id);
	else
		record_save("guild_due", guild_id, &left);
}
// Guild storage. Only one player can have it open, on whichever map.
std::unordered_map<int32, int32> storage_users;
bool mapif_parse_LoadGuildStorage(int32 fd) {
	uint32 account_id = RFIFOL(fd, 2);
	int32 guild_id = RFIFOL(fd, 6);
	struct s_storage stor;
	memset(&stor, 0, sizeof(struct s_storage));
	int32 user = storage_users[guild_id];
	bool there = inter_guild_fromsql(guild_id) != nullptr && (user == 0 || user == account_id);
	if (there) {
		storage_users[guild_id] = account_id;
		record_load("guild_storage", guild_id, &stor);
		host_bound_into(guild_id, &stor, inter_guild_storagemax(guild_id));
	}
	// Only the items: a whole s_storage is too long for a packet.
	int32 count = 0, size = sizeof(struct item);
	WFIFOHEAD(fd, 16 + MAX_GUILD_STORAGE * size);
	for (int32 i = 0; i < MAX_GUILD_STORAGE; i++) {
		if (stor.u.items_guild[i].nameid != 0) {
			memcpy(WFIFOP(fd, 16 + count * size), &stor.u.items_guild[i], size);
			count++;
		}
	}
	WFIFOW(fd, 0) = 0x3818;
	WFIFOW(fd, 2) = 16 + count * size;
	WFIFOL(fd, 4) = account_id;
	WFIFOL(fd, 8) = there ? guild_id : 0;
	WFIFOW(fd, 12) = inter_guild_storagemax(guild_id);
	WFIFOW(fd, 14) = count;
	WFIFOSET(fd, WFIFOW(fd, 2));
	return false;
}
// Who took what from it and put what into it, the latest first.
struct guild_log_entry {
	uint32 id;
	char name[NAME_LENGTH];
	char time[NAME_LENGTH];
	struct item item;
	int16 amount;
};
struct host_guild_log { std::vector<struct guild_log_entry> entries; };
void host_storage_moves(int32 fd) {
	int32 guild_id = RFIFOL(fd, 4);
	int32 size = sizeof(struct guild_log_entry);
	int32 count = (RFIFOW(fd, 2) - 8) / size;
	struct host_guild_log before;
	struct host_guild_log log;
	record_load("guild_log", guild_id, &before);
	uint32 last = before.entries.empty() ? 0 : before.entries[0].id;
	for (int32 i = count - 1; i >= 0; i--) {
		struct guild_log_entry* entry = (struct guild_log_entry*)RFIFOP(fd, 8 + i * size);
		entry->id = last + i + 1;
		log.entries.push_back(*entry);
	}
	for (int32 i = 0; i < before.entries.size() && log.entries.size() < 100; i++)
		log.entries.push_back(before.entries[i]);
	record_save("guild_log", guild_id, &log);
}
void host_storage_log(int32 fd, int32 account_id, int32 guild_id) {
	struct host_guild_log log;
	record_load("guild_log", guild_id, &log);
	int32 size = sizeof(struct guild_log_entry);
	WFIFOHEAD(fd, 8 + log.entries.size() * size);
	WFIFOW(fd, 0) = 0x3f04;
	WFIFOW(fd, 2) = 8 + log.entries.size() * size;
	WFIFOL(fd, 4) = account_id;
	for (int32 i = 0; i < log.entries.size(); i++)
		memcpy(WFIFOP(fd, 8 + i * size), &log.entries[i], size);
	WFIFOSET(fd, WFIFOW(fd, 2));
}
// The map writes the record itself, together with the player.
void host_storage_closed(int32 guild_id, int32 account_id) {
	if (storage_users[guild_id] == account_id)
		storage_users.erase(guild_id);
}
void host_storage_left(int32 account_id) {
	std::vector<int32> open;
	for (const auto& pair : storage_users) {
		if (pair.second == account_id)
			open.push_back(pair.first);
	}
	for (int32 guild : open)
		storage_users.erase(guild);
}

// Pets, homunculi, mercenaries and elementals
int32 inter_pet_tosql(int32 pet_id, struct s_pet* p) {
	p->hungry = cap_value(p->hungry, 0, 100);
	p->intimate = cap_value(p->intimate, 0, 1000);
	if (pet_id == -1)
		p->pet_id = record_new("pet");
	record_save("pet", p->pet_id, p);
	return 1;
}
int32 inter_pet_fromsql(int32 pet_id, struct s_pet* p) {
	memset(p, 0, sizeof(struct s_pet));
	record_load("pet", pet_id, p);
	return 0;
}
int32 inter_pet_delete(int32 pet_id) { record_delete("pet", pet_id); return 0; }
bool mapif_homunculus_save(struct s_homunculus* hd) {
	if (hd->hom_id == 0)
		hd->hom_id = record_new("homunculus");
	record_save("homunculus", hd->hom_id, hd);
	return true;
}
bool mapif_homunculus_load(int32 homun_id, struct s_homunculus* hd) {
	memset(hd, 0, sizeof(struct s_homunculus));
	return record_load("homunculus", homun_id, hd);
}
bool mapif_homunculus_delete(int32 homun_id) { record_delete("homunculus", homun_id); return true; }
bool mapif_mercenary_save(struct s_mercenary* merc) {
	if (merc->mercenary_id == 0)
		merc->mercenary_id = record_new("mercenary");
	record_save("mercenary", merc->mercenary_id, merc);
	return true;
}
bool mapif_mercenary_load(int32 merc_id, uint32 char_id, struct s_mercenary* merc) {
	memset(merc, 0, sizeof(struct s_mercenary));
	return record_load("mercenary", merc_id, merc) && merc->char_id == char_id;
}
bool mapif_mercenary_delete(int32 merc_id) { record_delete("mercenary", merc_id); return true; }
bool mapif_elemental_save(struct s_elemental* ele) {
	if (ele->elemental_id == 0)
		ele->elemental_id = record_new("elemental");
	record_save("elemental", ele->elemental_id, ele);
	return true;
}
bool mapif_elemental_load(int32 ele_id, uint32 char_id, struct s_elemental* ele) {
	memset(ele, 0, sizeof(struct s_elemental));
	return record_load("elemental", ele_id, ele) && ele->char_id == char_id;
}
bool mapif_elemental_delete(int32 ele_id) { record_delete("elemental", ele_id); return true; }

// Clans. The maps know them; we count who is online, and note when members
// were last seen, as those who stay away too long are out.
#define CLAN_DAYS_AWAY 14
struct host_clan_member { int32 clan_id; time_t seen; };
int32 host_clan_online[16];
int32 inter_clan_init() { return 0; }
// See host_clan_news in host.hpp for the changes.
void host_clan_change(int32 fd) {
	uint32 char_id = RFIFOL(fd, 6);
	int32 clan_id = RFIFOL(fd, 10);
	int32 change = RFIFOL(fd, 14);
	if (clan_id < 1 || clan_id > ARRAYLENGTH(host_clans))
		return;
	struct host_clan_member member;
	bool known = record_load("clan_member", char_id, &member);
	time_t now = time(nullptr);
	bool away = change == 2 && known && member.clan_id == clan_id && now - member.seen > CLAN_DAYS_AWAY * 24 * 60 * 60;
	member.clan_id = clan_id;
	member.seen = now;
	if (change == -1)
		record_delete("clan_member", char_id);
	else if (change != 0)
		record_save("clan_member", char_id, &member);
	if (change > 0)
		host_clan_online[clan_id]++;
	else if (change < 0 && host_clan_online[clan_id] > 0)
		host_clan_online[clan_id]--;
	unsigned char buf[8];
	WBUFW(buf, 0) = 0x38A2;
	WBUFL(buf, 2) = clan_id;
	WBUFW(buf, 6) = host_clan_online[clan_id];
	if (change == 0)
		chmapif_send(fd, buf, 8);
	else
		chmapif_sendall(buf, 8);
	if (away) {
		WFIFOHEAD(fd, 10);
		WFIFOW(fd, 0) = 0x3f07;
		WFIFOL(fd, 2) = RFIFOL(fd, 2);
		WFIFOL(fd, 6) = char_id;
		WFIFOSET(fd, 10);
	}
}

// Friends
void host_friend_state(int32 to_map, int32 to, int32 account_id, int32 char_id, bool online) {
	WFIFOHEAD(to_map, 15);
	WFIFOW(to_map, 0) = 0x3f02;
	WFIFOL(to_map, 2) = to;
	WFIFOL(to_map, 6) = account_id;
	WFIFOL(to_map, 10) = char_id;
	WFIFOB(to_map, 14) = online;
	WFIFOSET(to_map, 15);
}
void host_friends(int32 fd) {
	int32 account_id = RFIFOL(fd, 4);
	int32 char_id = RFIFOL(fd, 8);
	bool online = RFIFOB(fd, 12) != 0;
	int32 count = (RFIFOW(fd, 2) - 13) / 4;
	for (int32 i = 0; i < count; i++) {
		struct s_person person;
		if (!person_get(RFIFOL(fd, 13 + i * 4), &person) || person.server <= 0)
			continue;
		host_friend_state(person.server, person.account_id, account_id, char_id, online);
		if (online)
			host_friend_state(fd, account_id, person.account_id, person.char_id, true);
	}
}
// Who removed friends that were not online.
struct host_unfriended { std::vector<int32> ids; };
void host_unfriend(int32 char_id, int32 by) {
	struct host_unfriended gone;
	record_load("unfriended", char_id, &gone);
	for (int32 id : gone.ids) {
		if (id == by)
			return;
	}
	gone.ids.push_back(by);
	record_save("unfriended", char_id, &gone);
}
// Passes on what a player on one map wants from one on another. The numbers
// are those of host_tell in host.hpp.
enum { TELL_FRIEND_GONE = 3, TELL_LENGTH = 70 };
void host_pass_on(int32 fd) {
	int32 length = RFIFOW(fd, 2);
	int32 char_id = RFIFOL(fd, 4);
	char name[NAME_LENGTH];
	safestrncpy(name, RFIFOCP(fd, 40), NAME_LENGTH);
	if (char_id == 0)
		char_id = person_find(name);
	struct s_person person;
	bool there = person_get(char_id, &person) && person.server > 0;
	if (!there && RFIFOW(fd, 64) == TELL_FRIEND_GONE) {
		host_unfriend(char_id, RFIFOL(fd, 12));
		return;
	}
	int32 to = there ? person.server : fd;
	WFIFOHEAD(to, length);
	memcpy(WFIFOP(to, 0), RFIFOP(fd, 0), length);
	WFIFOW(to, 0) = there ? 0x3f10 : 0x3f11;
	WFIFOL(to, 4) = there ? person.account_id : 0;
	WFIFOSET(to, length);
}
void host_unfriended_online(uint32 char_id) {
	struct host_unfriended gone;
	struct s_person person;
	if (!record_load("unfriended", char_id, &gone) || !person_get(char_id, &person))
		return;
	for (int32 id : gone.ids) {
		struct s_person by;
		memset(&by, 0, sizeof(struct s_person));
		person_get(id, &by);
		WFIFOHEAD(person.server, TELL_LENGTH + 1);
		memset(WFIFOP(person.server, 0), 0, TELL_LENGTH + 1);
		WFIFOW(person.server, 0) = 0x3f10;
		WFIFOW(person.server, 2) = TELL_LENGTH + 1;
		WFIFOL(person.server, 4) = person.account_id;
		WFIFOL(person.server, 8) = by.account_id;
		WFIFOL(person.server, 12) = id;
		WFIFOW(person.server, 64) = TELL_FRIEND_GONE;
		WFIFOSET(person.server, TELL_LENGTH + 1);
	}
	record_delete("unfriended", char_id);
}

// Letters
struct host_mailbox { std::vector<int32> ids; };
bool mail_loadmessage(int32 mail_id, struct mail_message* msg) {
	memset(msg, 0, sizeof(struct mail_message));
	if (!record_load("mail", mail_id, msg))
		return false;
	msg->scheduled_deletion = 0;
	if (msg->type == MAIL_INBOX_NORMAL && charserv_config.mail_return_days > 0)
		msg->scheduled_deletion = msg->timestamp + charserv_config.mail_return_days * 24 * 60 * 60;
	else if (msg->type == MAIL_INBOX_RETURNED && charserv_config.mail_delete_days > 0)
		msg->scheduled_deletion = msg->timestamp + charserv_config.mail_delete_days * 24 * 60 * 60;
	return true;
}
int32 mail_savemessage(struct mail_message* msg) {
	msg->id = record_new("mail");
	record_save("mail", msg->id, msg);
	struct host_mailbox box;
	record_load("mailbox", msg->dest_id, &box);
	box.ids.push_back(msg->id);
	record_save("mailbox", msg->dest_id, &box);
	return msg->id;
}
void host_mail_status(int32 mail_id, int32 status) {
	struct mail_message msg;
	if (mail_loadmessage(mail_id, &msg)) {
		msg.status = (enum mail_status)status;
		record_save("mail", mail_id, &msg);
	}
}
int32 mail_fromsql(uint32 char_id, struct mail_data* md) {
	memset(md, 0, sizeof(struct mail_data));
	struct host_mailbox box;
	record_load("mailbox", char_id, &box);
	md->full = box.ids.size() > MAIL_MAX_INBOX;
	for (int32 id : box.ids) {
		if (md->amount >= MAIL_MAX_INBOX)
			break;
		struct mail_message* msg = &md->msg[md->amount];
		if (!mail_loadmessage(id, msg))
			continue;
		md->amount++;
		if (msg->status == MAIL_NEW) {
			msg->status = MAIL_UNREAD;
			host_mail_status(id, MAIL_UNREAD);
			md->unchecked++;
		} else if (msg->status == MAIL_UNREAD)
			md->unread++;
	}
	return 1;
}
void mapif_parse_Mail_read(int32 fd) { host_mail_status(RFIFOL(fd, 2), MAIL_READ); }
// What was taken out of letters and is on its way to its player. The map says
// what of it could not be given, which goes back.
struct host_taken { int32 mail_id; uint32 char_id; int32 zeny; std::vector<struct item> items; };
std::vector<host_taken> host_on_the_way;
void host_put_back(struct host_taken& back) {
	if (back.zeny <= 0 && back.items.empty())
		return;
	// More than a letter holds.
	if (back.items.size() > MAIL_MAX_ITEM) {
		struct host_taken rest;
		rest.mail_id = 0;
		rest.char_id = back.char_id;
		rest.zeny = 0;
		while (back.items.size() > MAIL_MAX_ITEM) {
			rest.items.push_back(back.items[MAIL_MAX_ITEM]);
			back.items.erase(back.items.begin() + MAIL_MAX_ITEM);
		}
		host_put_back(rest);
	}
	struct mail_message msg;
	bool there = mail_loadmessage(back.mail_id, &msg) && msg.dest_id == back.char_id;
	if (!there) {
		struct s_person person;
		memset(&msg, 0, sizeof(struct mail_message));
		msg.dest_id = back.char_id;
		if (person_get(back.char_id, &person))
			safestrncpy(msg.dest_name, person.name, NAME_LENGTH);
		safestrncpy(msg.send_name, "Server", NAME_LENGTH);
		safestrncpy(msg.title, "Not received", MAIL_TITLE_LENGTH);
		msg.type = MAIL_INBOX_NORMAL;
		msg.timestamp = time(nullptr);
	}
	msg.status = MAIL_UNREAD;
	msg.zeny += back.zeny;
	int32 at = 0;
	for (int32 i = 0; i < back.items.size(); i++) {
		while (at < MAIL_MAX_ITEM && msg.item[at].nameid != 0)
			at++;
		if (at < MAIL_MAX_ITEM)
			memcpy(&msg.item[at], &back.items[i], sizeof(struct item));
	}
	if (there)
		record_save("mail", back.mail_id, &msg);
	else
		mail_savemessage(&msg);
}
void host_mail_given(int32 fd) {
	int32 mail_id = RFIFOL(fd, 4);
	for (int32 i = 0; i < host_on_the_way.size(); i++) {
		if (host_on_the_way[i].mail_id != mail_id)
			continue;
		struct host_taken back;
		back.mail_id = mail_id;
		back.char_id = host_on_the_way[i].char_id;
		back.zeny = RFIFOL(fd, 8);
		for (int32 at = 12; at + sizeof(struct item) <= RFIFOW(fd, 2); at += sizeof(struct item)) {
			struct item item;
			memcpy(&item, RFIFOP(fd, at), sizeof(struct item));
			back.items.push_back(item);
		}
		host_on_the_way.erase(host_on_the_way.begin() + i);
		host_put_back(back);
		return;
	}
}
// The server ends, and nobody will take what is still on its way.
void host_stop() {
	for (struct host_taken& taken : host_on_the_way)
		host_put_back(taken);
	host_on_the_way.clear();
}
void mapif_Mail_getattach(int32 fd, uint32 char_id, int32 mail_id, int32 type) {
	struct mail_message msg;
	if (!mail_loadmessage(mail_id, &msg) || msg.dest_id != char_id)
		return;
	struct mail_message left;
	memcpy(&left, &msg, sizeof(struct mail_message));
	bool any = false;
	if (!(type & MAIL_ATT_ZENY))
		msg.zeny = 0;
	else if (msg.zeny > 0) {
		left.zeny = 0;
		any = true;
	}
	for (int32 i = 0; i < MAIL_MAX_ITEM; i++) {
		if (!(type & MAIL_ATT_ITEM))
			memset(&msg.item[i], 0, sizeof(struct item));
		else if (msg.item[i].nameid > 0 && msg.item[i].amount > 0) {
			memset(&left.item[i], 0, sizeof(struct item));
			any = true;
		}
	}
	if (!any)
		return;
	record_save("mail", mail_id, &left);
	struct host_taken taken;
	taken.mail_id = mail_id;
	taken.char_id = char_id;
	taken.zeny = msg.zeny;
	for (int32 i = 0; i < MAIL_MAX_ITEM; i++) {
		if (msg.item[i].nameid > 0 && msg.item[i].amount > 0)
			taken.items.push_back(msg.item[i]);
	}
	host_on_the_way.push_back(taken);
	WFIFOHEAD(fd, sizeof(struct item) * MAIL_MAX_ITEM + 16);
	WFIFOW(fd, 0) = 0x384a;
	WFIFOW(fd, 2) = sizeof(struct item) * MAIL_MAX_ITEM + 16;
	WFIFOL(fd, 4) = char_id;
	WFIFOL(fd, 8) = mail_id;
	WFIFOL(fd, 12) = msg.zeny;
	memcpy(WFIFOP(fd, 16), &msg.item, sizeof(struct item) * MAIL_MAX_ITEM);
	WFIFOSET(fd, WFIFOW(fd, 2));
}
bool mapif_Mail_delete(int32 fd, uint32 char_id, int32 mail_id, uint32 account_id) {
	struct mail_message msg;
	bool failed = !mail_loadmessage(mail_id, &msg) || msg.dest_id != char_id;
	if (!failed) {
		struct host_mailbox box;
		struct host_mailbox kept;
		record_load("mailbox", char_id, &box);
		for (int32 id : box.ids) {
			if (id != mail_id)
				kept.ids.push_back(id);
		}
		if (kept.ids.empty())
			record_delete("mailbox", char_id);
		else
			record_save("mailbox", char_id, &kept);
		record_delete("mail", mail_id);
	}
	if (fd <= 0) {
		struct s_person person;
		if (!person_get(char_id, &person) || person.server <= 0)
			return !failed;
		fd = person.server;
	}
	WFIFOHEAD(fd, 11);
	WFIFOW(fd, 0) = 0x384b;
	WFIFOL(fd, 2) = char_id;
	WFIFOL(fd, 6) = mail_id;
	WFIFOB(fd, 10) = failed;
	WFIFOSET(fd, 11);
	return !failed;
}
void mapif_Mail_return(int32 fd, uint32 char_id, int32 mail_id, uint32 account_id_receiver, uint32 account_id_sender) {
	struct mail_message msg;
	if (!mail_loadmessage(mail_id, &msg) || msg.dest_id != char_id)
		return;
	if (!mapif_Mail_delete(0, char_id, mail_id, 0) || msg.send_id == 0)
		return;
	if (fd <= 0 && !charserv_config.mail_return_empty) {
		int32 i;
		ARR_FIND(0, MAIL_MAX_ITEM, i, msg.item[i].nameid > 0);
		if (i == MAIL_MAX_ITEM && msg.zeny == 0)
			return;
	}
	char text[MAIL_TITLE_LENGTH + 3];
	int32 sender = msg.send_id;
	msg.send_id = msg.dest_id;
	msg.dest_id = sender;
	safestrncpy(text, msg.send_name, NAME_LENGTH);
	safestrncpy(msg.send_name, msg.dest_name, NAME_LENGTH);
	safestrncpy(msg.dest_name, text, NAME_LENGTH);
	snprintf(text, sizeof(text), "RE:%s", msg.title);
	safestrncpy(msg.title, text, MAIL_TITLE_LENGTH);
	msg.status = MAIL_NEW;
	msg.type = MAIL_INBOX_RETURNED;
	msg.timestamp = time(nullptr);
	int32 made = mail_savemessage(&msg);
	mapif_Mail_new(&msg);
	if (fd <= 0) {
		struct s_person person;
		if (!person_get(char_id, &person) || person.server <= 0)
			return;
		fd = person.server;
	}
	WFIFOHEAD(fd, 11);
	WFIFOW(fd, 0) = 0x384c;
	WFIFOL(fd, 2) = char_id;
	WFIFOL(fd, 6) = mail_id;
	WFIFOB(fd, 10) = made == 0;
	WFIFOSET(fd, 11);
}
void mapif_parse_Mail_send(int32 fd) {
	struct mail_message msg;
	if (RFIFOW(fd, 2) != 8 + sizeof(struct mail_message))
		return;
	memcpy(&msg, RFIFOP(fd, 8), sizeof(struct mail_message));
	struct s_person person;
	int32 to = msg.dest_id != 0 ? msg.dest_id : person_find(msg.dest_name);
	msg.dest_id = 0;
	if (person_get(to, &person)) {
		msg.dest_id = to;
		safestrncpy(msg.dest_name, person.name, NAME_LENGTH);
	}
	msg.status = MAIL_NEW;
	msg.id = 0;
	if (msg.dest_id > 0)
		mail_savemessage(&msg);
	mapif_Mail_send(fd, &msg);
	mapif_Mail_new(&msg);
}
void mapif_parse_Mail_receiver_check(int32 fd) {
	char name[NAME_LENGTH];
	safestrncpy(name, RFIFOCP(fd, 6), NAME_LENGTH);
	struct s_person person;
	memset(&person, 0, sizeof(struct s_person));
	person_get(person_find(name), &person);
	mapif_Mail_receiver_send(fd, RFIFOL(fd, 2), person.char_id, person.class_, person.level, person.name);
}

// Auctions. Each is a record, and `run` in hub.rs has us look for those whose
// time is over. What a map took for an auction or a bid that comes to nothing
// goes back like the contents of a letter: what the player cannot take, or all
// of it if they are not there any more, comes by letter.
int32 host_returns = 0;
// The kind says what for: HOST_BACK_AUCTION or that of a deal.
void host_give_back(uint32 char_id, int32 kind, int32 result, int32 zeny, std::vector<struct item>& items) {
	struct s_person person;
	struct host_taken back;
	back.mail_id = --host_returns;
	back.char_id = char_id;
	back.zeny = zeny;
	for (struct item& item : items)
		back.items.push_back(item);
	if (!person_get(char_id, &person) || person.server <= 0) {
		host_put_back(back);
		return;
	}
	int32 fd = person.server, size = 24 + items.size() * sizeof(struct item);
	WFIFOHEAD(fd, size);
	WFIFOW(fd, 0) = 0x3f0b;
	WFIFOW(fd, 2) = size;
	WFIFOL(fd, 4) = char_id;
	WFIFOL(fd, 8) = back.mail_id;
	WFIFOL(fd, 12) = zeny;
	WFIFOL(fd, 16) = result;
	WFIFOL(fd, 20) = kind;
	for (int32 i = 0; i < items.size(); i++)
		memcpy(WFIFOP(fd, 24 + i * sizeof(struct item)), &items[i], sizeof(struct item));
	host_on_the_way.push_back(back);
	WFIFOSET(fd, size);
}
// A deal goes to the map of the shop, which answers with what the customer
// gets. Until then what they gave is on its way too.
void host_deal_items(const struct host_deal& deal, std::vector<struct item>& items) {
	for (int32 i = 0; i < deal.count && deal.items[i].nameid > 0; i++)
		items.push_back(deal.items[i]);
}
void host_deal_asked(int32 fd) {
	struct host_deal deal;
	struct host_taken given;
	struct s_person person;
	memcpy(&deal, RFIFOP(fd, 4), sizeof(struct host_deal));
	if (deal.kind == HOST_DEAL_SELL)
		host_deal_items(deal, given.items);
	if (!person_get(deal.store_char_id, &person) || person.server <= 0) {
		host_give_back(deal.char_id, deal.kind, 0, deal.zeny, given.items);
		return;
	}
	deal.number = --host_returns;
	given.mail_id = deal.number;
	given.char_id = deal.char_id;
	given.zeny = deal.zeny;
	host_on_the_way.push_back(given);
	int32 size = 4 + sizeof(struct host_deal);
	WFIFOHEAD(person.server, size);
	WFIFOW(person.server, 0) = 0x3f12;
	WFIFOW(person.server, 2) = size;
	memcpy(WFIFOP(person.server, 4), &deal, sizeof(struct host_deal));
	WFIFOSET(person.server, size);
}
void host_deal_done(int32 fd) {
	struct host_deal deal;
	std::vector<struct item> items;
	memcpy(&deal, RFIFOP(fd, 4), sizeof(struct host_deal));
	int32 i;
	ARR_FIND(0, host_on_the_way.size(), i, host_on_the_way[i].mail_id == deal.number);
	if (i == host_on_the_way.size())
		return;
	host_on_the_way.erase(host_on_the_way.begin() + i);
	host_deal_items(deal, items);
	host_give_back(deal.char_id, deal.kind, deal.done, deal.zeny, items);
}
void auction_save(std::shared_ptr<struct auction_data> auction) {
	if (auction)
		record_save("auction", auction->auction_id, auction.get());
}
uint32 auction_create(std::shared_ptr<struct auction_data> auction) {
	auction->timestamp = time(nullptr) + auction->hours * 3600;
	auction->item.amount = 1;
	auction->item.identify = 1;
	auction->item.expire_time = 0;
	auction->auction_end_timer = INVALID_TIMER;
	auction->auction_id = record_new("auction");
	auction_db[auction->auction_id] = auction;
	auction_save(auction);
	return auction->auction_id;
}
void auction_delete(std::shared_ptr<struct auction_data> auction) {
	uint32 auction_id = auction->auction_id;
	record_delete("auction", auction_id);
	auction_db.erase(auction_id);
}
void inter_auctions_fromsql() {
	std::vector<int32> ids;
	record_list("auction", ids);
	for (int32 id : ids) {
		std::shared_ptr<struct auction_data> auction = std::make_shared<struct auction_data>();
		if (record_load("auction", id, auction.get()))
			auction_db[id] = auction;
	}
}
void host_auctions_end() {
	std::vector<uint32> over;
	time_t now = time(nullptr);
	for (const auto& pair : auction_db) {
		if (pair.second->timestamp <= now)
			over.push_back(pair.first);
	}
	for (uint32 id : over)
		auction_end_timer(INVALID_TIMER, 0, id, 0);
}
void mapif_Auction_register(int32 fd, struct auction_data* auction) {
	if (auction->auction_id == 0) {
		// The map notes the fee here, see intif_Auction_register in host.hpp.
		std::vector<struct item> items;
		items.push_back(auction->item);
		host_give_back(auction->seller_id, HOST_BACK_AUCTION, 4, auction->timestamp, items);
		return;
	}
	int32 len = sizeof(struct auction_data) + 4;
	WFIFOHEAD(fd, len);
	WFIFOW(fd, 0) = 0x3851;
	WFIFOW(fd, 2) = len;
	memcpy(WFIFOP(fd, 4), auction, sizeof(struct auction_data));
	WFIFOSET(fd, len);
}
void mapif_Auction_bid(int32 fd, uint32 char_id, int32 bid, unsigned char result) {
	std::vector<struct item> none;
	host_give_back(char_id, HOST_BACK_AUCTION, result, bid, none);
}

// Returns old letters to their senders, and removes what came back.
void host_old_letters() {
	std::vector<int32> ids;
	record_list("mail", ids);
	time_t now = time(nullptr);
	for (int32 id : ids) {
		struct mail_message msg;
		if (!mail_loadmessage(id, &msg) || msg.scheduled_deletion == 0 || msg.scheduled_deletion > now)
			continue;
		if (msg.type == MAIL_INBOX_NORMAL)
			mapif_Mail_return(0, msg.dest_id, id, 0, 0);
		else
			mapif_Mail_delete(0, msg.dest_id, id, 0);
	}
}

// Achievements
struct host_achievements { std::vector<struct achievement> list; };
struct achievement* mapif_achievements_fromsql(uint32 char_id, int32* count) {
	struct host_achievements all;
	record_load("achievements", char_id, &all);
	*count = all.list.size();
	if (all.list.empty())
		return nullptr;
	struct achievement* log = (struct achievement*)aCalloc(*count, sizeof(struct achievement));
	for (int32 i = 0; i < *count; i++)
		memcpy(&log[i], &all.list[i], sizeof(struct achievement));
	return log;
}
int32 mapif_parse_achievement_save(int32 fd) {
	int32 count = (RFIFOW(fd, 2) - 8) / sizeof(struct achievement);
	uint32 char_id = RFIFOL(fd, 4);
	struct host_achievements all;
	if (count > 0) {
		struct achievement* log = (struct achievement*)RFIFOP(fd, 8);
		for (int32 i = 0; i < count; i++)
			all.list.push_back(log[i]);
	}
	record_save("achievements", char_id, &all);
	mapif_achievement_save(fd, char_id, true);
	return 0;
}
int32 mapif_parse_achievement_reward(int32 fd) {
	time_t current = 0;
	uint32 char_id = RFIFOL(fd, 2);
	int32 achievement_id = RFIFOL(fd, 6);
	struct host_achievements all;
	record_load("achievements", char_id, &all);
	for (int32 i = 0; i < all.list.size(); i++) {
		if (all.list[i].achievement_id == achievement_id && all.list[i].completed > 0 && all.list[i].rewarded == 0) {
			current = time(nullptr);
			all.list[i].rewarded = current;
		}
	}
	if (current > 0) {
		record_save("achievements", char_id, &all);
		if (RFIFOL(fd, 10) > 0) {
			struct item item;
			char text[MAIL_BODY_LENGTH];
			memset(&item, 0, sizeof(struct item));
			item.nameid = RFIFOL(fd, 10);
			item.amount = RFIFOW(fd, 14);
			item.identify = 1;
			safesnprintf(text, MAIL_BODY_LENGTH, "[%s] Achievement Reward.", RFIFOCP(fd, 16 + NAME_LENGTH));
			mail_sendmail(0, "GM", char_id, RFIFOCP(fd, 16), "Achievement Reward Mail", text, 0, &item, 1);
		}
	}
	mapif_achievement_reward(fd, char_id, achievement_id, current);
	return 0;
}

// Whispers to other maps. We know who is where.
int32 mapif_wis_message(std::shared_ptr<struct WisData> wd) {
	unsigned char buf[2048];
	int32 headersize = 12 + 2 * NAME_LENGTH;
	struct s_person person;
	person_get(person_find(wd->dst), &person);
	WBUFW(buf, 0) = 0x3801;
	WBUFW(buf, 2) = headersize + wd->len;
	WBUFL(buf, 4) = wd->id;
	WBUFL(buf, 8) = wd->gmlvl;
	safestrncpy(WBUFCP(buf, 12), wd->src, NAME_LENGTH);
	safestrncpy(WBUFCP(buf, 12 + NAME_LENGTH), person.name, NAME_LENGTH);
	safestrncpy(WBUFCP(buf, 12 + 2 * NAME_LENGTH), wd->msg, wd->len);
	wd->count = 1;
	chmapif_send(person.server, buf, WBUFW(buf, 2));
	return 0;
}
int32 host_whispers = 0;
int32 mapif_parse_WisRequest(int32 fd) {
	int32 headersize = 8 + 2 * NAME_LENGTH;
	int32 length = RFIFOW(fd, 2) - headersize;
	if (length <= 0 || length >= WHISPER_MESSAGE_SIZE)
		return 0;
	char name[NAME_LENGTH];
	safestrncpy(name, RFIFOCP(fd, 8 + NAME_LENGTH), NAME_LENGTH);
	struct s_person person;
	if (!person_get(person_find(name), &person) || person.server <= 0) {
		mapif_wis_reply(fd, RFIFOCP(fd, 8), 1);
		return 0;
	}
	check_ttl_wisdata();
	std::shared_ptr<struct WisData> wd = std::make_shared<struct WisData>();
	wd->id = ++host_whispers;
	wd->fd = fd;
	wd->len = length;
	wd->gmlvl = RFIFOL(fd, 4);
	safestrncpy(wd->src, RFIFOCP(fd, 8), NAME_LENGTH);
	safestrncpy(wd->dst, name, NAME_LENGTH);
	safestrncpy(wd->msg, RFIFOCP(fd, 8 + 2 * NAME_LENGTH), length);
	wd->tick = gettick();
	wis_db[wd->id] = wd;
	mapif_wis_message(wd);
	return 0;
}

// Famous smiths, alchemists and taekwon masters, best first.
struct host_fame { struct fame_list list[3][MAX_FAME_LIST]; };
struct host_fame host_famous;
void host_send_fame(int32 fd) {
	WFIFOHEAD(fd, 8 + sizeof(struct host_fame));
	WFIFOW(fd, 0) = 0x2b1b;
	WFIFOW(fd, 2) = 8 + sizeof(struct host_fame);
	WFIFOW(fd, 4) = 8 + 2 * MAX_FAME_LIST * sizeof(struct fame_list);
	WFIFOW(fd, 6) = 8 + MAX_FAME_LIST * sizeof(struct fame_list);
	memcpy(WFIFOP(fd, 8), &host_famous, sizeof(struct host_fame));
	WFIFOSET(fd, WFIFOW(fd, 2));
}
void host_fame_update(int32 fd) {
	int32 char_id = RFIFOL(fd, 2);
	int32 fame = RFIFOL(fd, 6);
	int32 type = RFIFOB(fd, 10);
	struct s_person person;
	if (type < 0 || type > 2 || !person_get(char_id, &person))
		return;
	struct fame_list* list = host_famous.list[type];
	int32 at;
	ARR_FIND(0, MAX_FAME_LIST - 1, at, list[at].id == char_id);
	if (list[at].id != char_id && fame <= list[at].fame)
		return;
	list[at].id = char_id;
	list[at].fame = fame;
	safestrncpy(list[at].name, person.name, NAME_LENGTH);
	while (at > 0 && list[at - 1].fame < list[at].fame) {
		std::swap(list[at - 1], list[at]);
		at--;
	}
	while (at + 1 < MAX_FAME_LIST && list[at + 1].fame > list[at].fame) {
		std::swap(list[at + 1], list[at]);
		at++;
	}
	record_save("fame", 1, &host_famous);
	host_send_fame(-1);
}

// What is no record. It goes with the server from old rules to new ones, see
// `renew` in hub.rs, so whatever else lasts longer than a packet belongs here.
struct host_kept {
	std::vector<host_taken> on_the_way;
	int32 returns;
	std::unordered_map<int32, struct party_data> parties;
	std::unordered_map<int32, CharGuild> guilds;
	std::unordered_map<int32, int32> storage_users;
	int32 clan_online[16];
	std::unordered_map<int32, struct WisData> whispers;
	int32 last_whisper;
};
struct host_kept host_all_kept;
void host_pack() {
	struct host_kept* all = &host_all_kept;
	all->on_the_way = host_on_the_way;
	all->returns = host_returns;
	all->parties.clear();
	for (const auto& pair : party_db)
		all->parties[pair.first] = *pair.second;
	all->guilds.clear();
	for (const auto& pair : guild_db)
		all->guilds[pair.first] = *pair.second;
	all->storage_users.clear();
	for (const auto& pair : storage_users) {
		if (pair.second != 0)
			all->storage_users[pair.first] = pair.second;
	}
	memcpy(all->clan_online, host_clan_online, sizeof(host_clan_online));
	all->whispers.clear();
	for (const auto& pair : wis_db)
		all->whispers[pair.first] = *pair.second;
	all->last_whisper = host_whispers;
}
void host_unpack() {
	struct host_kept* all = &host_all_kept;
	host_on_the_way = all->on_the_way;
	host_returns = all->returns;
	for (const auto& pair : all->parties) {
		std::shared_ptr<struct party_data> party = std::make_shared<struct party_data>();
		*party = pair.second;
		party_db[pair.first] = party;
	}
	for (const auto& pair : all->guilds) {
		std::shared_ptr<CharGuild> guild = std::make_shared<CharGuild>();
		*guild = pair.second;
		guild_db[pair.first] = guild;
	}
	storage_users = all->storage_users;
	memcpy(host_clan_online, all->clan_online, sizeof(host_clan_online));
	for (const auto& pair : all->whispers) {
		std::shared_ptr<struct WisData> whisper = std::make_shared<struct WisData>();
		*whisper = pair.second;
		wis_db[pair.first] = whisper;
	}
	host_whispers = all->last_whisper;
}
// New tables may ask for other experience.
void host_renewed() {
	struct host_kept none = {};
	host_all_kept = none;
	for (const auto& pair : guild_db)
		guild_calcinfo(pair.second);
}

// What the hub calls.
void host_start() {
	host_config();
	inter_clan_init();
	inter_pet_sql_init();
	record_load("fame", 1, &host_famous);
	inter_auctions_fromsql();
}
// This never reached its map, so nobody will answer.
void host_missed(int32 fd) {
	int32 command = RFIFOW(fd, 0), number = RFIFOL(fd, 8), i;
	if (command == 0x3f12) {
		struct host_deal deal;
		std::vector<struct item> items;
		memcpy(&deal, RFIFOP(fd, 4), sizeof(struct host_deal));
		number = deal.number;
		ARR_FIND(0, host_on_the_way.size(), i, host_on_the_way[i].mail_id == number);
		if (i == host_on_the_way.size())
			return;
		host_on_the_way.erase(host_on_the_way.begin() + i);
		if (deal.kind == HOST_DEAL_SELL)
			host_deal_items(deal, items);
		host_give_back(deal.char_id, deal.kind, 0, deal.zeny, items);
	} else if (command == 0x3f0b || command == 0x384a) {
		ARR_FIND(0, host_on_the_way.size(), i, host_on_the_way[i].mail_id == number);
		if (i == host_on_the_way.size())
			return;
		struct host_taken back = host_on_the_way[i];
		host_on_the_way.erase(host_on_the_way.begin() + i);
		host_put_back(back);
	}
}
void host_packet(int32 fd) {
	switch (RFIFOW(fd, 0)) {
		case 0x2b1a: host_send_fame(fd); break;
		case 0x2b10: host_fame_update(fd); break;
		case 0x3f01: host_storage_closed(RFIFOL(fd, 2), RFIFOL(fd, 6)); break;
		case 0x3f03: host_storage_moves(fd); break;
		case 0x3f04: host_storage_log(fd, RFIFOL(fd, 2), RFIFOL(fd, 6)); break;
		case 0x3f05: host_friends(fd); break;
		case 0x3f06: host_clan_change(fd); break;
		case 0x3f08: host_mail_given(fd); break;
		case 0x3f09: host_bound(fd); break;
		case 0x3f10: host_pass_on(fd); break;
		case 0x3f12: host_deal_asked(fd); break;
		case 0x3f13: host_deal_done(fd); break;
		default: inter_parse_frommap(fd);
	}
}
void host_online(uint32 char_id, int32 party_id, int32 guild_id) {
	inter_guild_CharOnline(char_id, guild_id);
	inter_party_CharOnline(char_id, party_id);
	host_unfriended_online(char_id);
	host_bound_online(char_id);
}
void host_offline(uint32 char_id, uint32 account_id, int32 party_id, int32 guild_id) {
	inter_party_CharOffline(char_id, party_id);
	inter_guild_CharOffline(char_id, guild_id);
	host_storage_left(account_id);
}
// A character is gone for good.
void host_deleted(uint32 char_id, uint32 account_id, int32 party_id, int32 guild_id, char* name) {
	if (party_id > 0)
		inter_party_leave(party_id, account_id, char_id, name);
	if (guild_id > 0)
		inter_guild_leave(guild_id, account_id, char_id);
	struct host_mailbox box;
	record_load("mailbox", char_id, &box);
	for (int32 id : box.ids)
		mapif_Mail_return(0, char_id, id, 0, 0);
	record_delete("achievements", char_id);
	record_delete("clan_member", char_id);
	record_delete("unfriended", char_id);
}
