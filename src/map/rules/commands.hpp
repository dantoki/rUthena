// What rAthena's @commands need from parts that are not read, and those of
// them that reach further than one map.

// Text files are read together with the rules.
struct host_file {
	std::string text;
	size_t at;
};
host_file* fopen(const char* name, const char* mode) {
	if (host_ask("file", 0, 0, name) == 0)
		return nullptr;
	host_file* file = new host_file();
	file->text = host_text(name, 0);
	file->at = 0;
	return file;
}
char* fgets(char* to, int32 size, host_file* file) {
	int32 length = 0;
	while (file->at < file->text.size() && length < size - 1) {
		char c = file->text[file->at];
		file->at++;
		to[length] = c;
		length++;
		if (c == '\n')
			break;
	}
	to[length] = '\0';
	return length > 0 ? to : nullptr;
}
int32 fclose(host_file* file) { return 0; }

void split_time(int32 time, int32* year, int32* month, int32* day, int32* hour, int32* minute, int32* second) {
	*year = time / 31536000;
	time -= *year * 31536000;
	*month = time / 2592000;
	time -= *month * 2592000;
	*day = time / 86400;
	time -= *day * 86400;
	*hour = time / 3600;
	time -= *hour * 3600;
	*minute = time / 60;
	*second = time - *minute * 60;
}
const char* timestamp2string(char* str, size_t size, time_t timestamp, const char* format) {
	strftime(str, size, format, localtime(&timestamp));
	return str;
}
int64 get_uptime(void) { return host_ask("uptime", 0, 0, ""); }

int32 msg_langstr2langtype(char* langtype) {
	const char* names[] = { "en", "ru", "sp", "gr", "ch", "ma", "id", "fr", "po", "th" };
	for (int32 i = 0; i < 10; i++) {
		if (strncmpi(langtype, names[i], 2) == 0)
			return i;
	}
	return -1;
}
const char* msg_langtype2langstr(int32 langtype) {
	const char* names[] = {
		"English (ENG)", "Russkiy (RUS)", "Espanol (SPN)", "Deutsch (GRM)", "Hanyu (CHN)", "Bahasa Malaysia (MAL)",
		"Bahasa Indonesia (IDN)", "Francais (FRN)", "Portugues Brasileiro (POR)", "Thai (THA)",
	};
	return langtype >= 0 && langtype < 10 ? names[langtype] : "??";
}
// There are only English messages.
int32 msg_checklangtype(int32 lang, bool display) { return lang == 0 ? 1 : lang < 0 || lang > 9 ? -1 : -2; }

bool e_mail_check(char* email) {
	int32 length = strlen(email);
	if (length < 3 || length > 39 || email[length - 1] == '@' || email[length - 1] == '.')
		return false;
	int32 signs = 0, place = 0;
	for (int32 i = 0; i < length; i++) {
		if (email[i] == '@') {
			signs++;
			place = i;
		} else if (email[i] <= ' ' || email[i] == ',' || email[i] == ';' || email[i] > '~') {
			return false;
		}
	}
	return signs == 1 && place > 0 && strchr(email + place, '.') != nullptr && email[place + 1] != '.';
}
int32 levenshtein(const char* a, const char* b) {
	int32 width = strlen(b);
	std::vector<int32> row(width + 1);
	for (int32 i = 0; i <= width; i++)
		row[i] = i;
	int32 length = strlen(a);
	for (int32 i = 0; i < length; i++) {
		int32 before = i;
		row[0] = i + 1;
		for (int32 j = 0; j < width; j++) {
			int32 cost = before + (a[i] == b[j] ? 0 : 1);
			before = row[j + 1];
			row[j + 1] = min(cost, min(row[j], before) + 1);
		}
	}
	return row[width];
}
void log_atcommand(map_session_data* sd, const char* message) {
	if (!pc_should_log_commands(sd) || host_ask("quiet", 0, 0, "") != 0)
		return;
	std::string line = std::string(sd->status.name) + " used " + message;
	host_audit(line.c_str());
}

// Somebody of another map who runs a command here.
void host_guest(map_session_data* sd, int32 id, int32 char_id, int32 group, int32 m, int32 x, int32 y, int32 party, int32 guild, int32 class_, int32 sex) {
	sd->id = id;
	sd->type = BL_PC;
	sd->fd = id;
	sd->status.account_id = id;
	sd->status.char_id = char_id;
	sd->group_id = group;
	sd->m = m;
	sd->mapindex = m;
	sd->x = x;
	sd->y = y;
	sd->status.party_id = party;
	sd->status.guild_id = guild;
	sd->status.class_ = class_;
	sd->status.sex = sex;
	sd->class_ = pc_jobid2mapid(class_);
	sd->followtimer = INVALID_TIMER;
	sd->followtarget = -1;
	sd->npc_timer_id = INVALID_TIMER;
	sd->state.active = 1;
	sd->state.pc_loaded = true;
	sd->guild = guild != 0 ? guild_search(guild) : nullptr;
	pc_group_pc_load(sd);
}
// What `is_atcommand` looks at before a command of a player, for those that go
// to all maps: 0 if it may run, 1 if nothing happens, 2 if it is only chat.
int32 host_command_blocked(map_session_data* sd, const char* command, int32 type) {
	if (sd->sc.getSCE(SC_NOCHAT) && sd->sc.getSCE(SC_NOCHAT)->val1 & MANNER_NOCOMMAND)
		return 1;
	if ((type == 1 || type == 3) && pc_get_group_level(sd) < map_getmapflag(sd->m, MF_NOCOMMAND)) {
		clif_displaymessage(sd->fd, msg_txt(sd, 143));
		return 2;
	}
	if (type != 1)
		return 0;
	if (sd->state.block_action & PCBLOCK_COMMANDS) {
		char output[CHAT_SIZE_MAX];
		sprintf(output, msg_txt(sd, 154), command);
		clif_displaymessage(sd->fd, output);
		return 1;
	}
	if (pc_isdead(sd) && pc_has_permission(sd, PC_PERM_DISABLE_CMD_DEAD)) {
		clif_displaymessage(sd->fd, msg_txt(sd, 1393));
		return 1;
	}
	return 0;
}
// As the original, but it knows the cell before the way there.
static int32 atcommand_jump(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	int16 x = 0, y = 0;
	sscanf(message, "%6hd %6hd", &x, &y);
	if (map_getmapflag(sd->m, MF_NOTELEPORT) && !pc_has_permission(sd, PC_PERM_WARP_ANYWHERE)) {
		clif_displaymessage(fd, msg_txt(sd, 248));
		return -1;
	}
	if (pc_isdead(sd)) {
		clif_displaymessage(fd, msg_txt(sd, 664));
		return -1;
	}
	if ((x || y) && map_getcell(sd->m, x, y, CELL_CHKNOPASS)) {
		clif_displaymessage(fd, msg_txt(sd, 2));
		if (!map_search_freecell(nullptr, sd->m, &x, &y, 10, 10, 1))
			x = y = 0;
	}
	if (x == 0 && y == 0)
		map_search_freecell(nullptr, sd->m, &x, &y, -1, -1, 1);
	if (pc_setpos(sd, sd->mapindex, x, y, CLR_TELEPORT) != SETPOS_OK)
		return -1;
	char output[CHAT_SIZE_MAX];
	sprintf(output, msg_txt(sd, 5), x, y);
	clif_displaymessage(fd, output);
	return 0;
}
// The name of the command in this line if the player may use it, or nothing.
std::string host_command_name(map_session_data* sd, const char* line, int32 type) {
	bool at = line[0] == atcommand_symbol;
	if (!at && line[0] != charcommand_symbol)
		return "";
	char command[CHAT_SIZE_MAX];
	if (sscanf(line, "%255s", command) < 1)
		return "";
	if ((type == 1 || type == 3) && atcmd_binding_count > 0 && get_atcommandbind_byname(command) != nullptr)
		return "";
	AtCommandInfo* info = get_atcommandinfo_byname(atcommand_alias_db.checkAlias(command + 1));
	if (info == nullptr)
		return "";
	if (type == 1 && (at ? info->at_groups[sd->group->index] : info->char_groups[sd->group->index]) == 0)
		return "";
	return info->command;
}
// Commands of this server, so that groups, @help and @commands know them too.
void host_add_command(const char* name) {
	if (get_atcommandinfo_byname(name) != nullptr)
		return;
	AtCommandInfo* info = new AtCommandInfo();
	safestrncpy(info->command, name, sizeof(info->command));
	info->func = atcommand_host;
	info->restriction = ATCMD_NOSCRIPT;
	strdb_put(atcommand_db, info->command, info);
}
static int32 atcommand_host(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	return host_ask("own", fd, sd->id, (std::string(atcommand_alias_db.checkAlias(command + 1)) + " " + message).c_str());
}

std::string host_command_names() {
	std::string all;
	DBIterator* iter = db_iterator(atcommand_db);
	for (AtCommandInfo* cmd = (AtCommandInfo*)dbi_first(iter); dbi_exists(iter); cmd = (AtCommandInfo*)dbi_next(iter))
		all = all + cmd->command + " ";
	dbi_destroy(iter);
	return all;
}

static int32 atcommand_mapexit(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	host_ask("shutdown", 0, 0, sd->status.name);
	return 0;
}
static int32 atcommand_users(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	host_ask("users", fd, 0, "");
	return 0;
}

// Reads files again, for the whole server.
#define HOST_RELOAD(name) \
	static int32 atcommand_ ## name(const int32 fd, map_session_data* sd, const char* command, const char* message) { \
		host_ask("files", fd, 0, #name); \
		return 0; \
	}
HOST_RELOAD(reloadscript)
HOST_RELOAD(reloaditemdb)
HOST_RELOAD(reloadcashdb)
HOST_RELOAD(reloadmobdb)
HOST_RELOAD(reloadskilldb)
HOST_RELOAD(reloadatcommand)
HOST_RELOAD(reloadbattleconf)
HOST_RELOAD(reloadstatusdb)
HOST_RELOAD(reloadpcdb)
HOST_RELOAD(reloadmotd)
HOST_RELOAD(reloadquestdb)
HOST_RELOAD(reloadmsgconf)
HOST_RELOAD(reloadinstancedb)
HOST_RELOAD(reloadachievementdb)
HOST_RELOAD(reloadattendancedb)
HOST_RELOAD(reloadbarterdb)
HOST_RELOAD(reloadlogconf)

// Files of NPCs, which are read in the background.
int32 host_npc_file(int32 fd, map_session_data* sd, const char* message, const char* what, int32 usage) {
	if (message == nullptr || *message == '\0') {
		clif_displaymessage(fd, msg_txt(sd, usage));
		return -1;
	}
	char path[1024];
	atcommand_normalize_npc_path(path, message, sizeof(path));
	host_ask("files", fd, 0, (std::string(what) + " " + path).c_str());
	return 0;
}
static int32 atcommand_loadnpc(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	return host_npc_file(fd, sd, message, "loadnpc", 1132);
}
static int32 atcommand_unloadnpcfile(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	return host_npc_file(fd, sd, message, "unloadnpcfile", 1385);
}
static int32 atcommand_reloadnpcfile(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	return host_npc_file(fd, sd, message, "reloadnpcfile", 733);
}
static int32 atcommand_unloadnpc(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	char name[NPC_NAME_LENGTH];
	if (message == nullptr || *message == '\0' || sscanf(message, "%49[^\n]", name) < 1) {
		clif_displaymessage(fd, msg_txt(sd, 1133)); // Please enter a NPC name (usage: @unloadnpc <NPC_name>).
		return -1;
	}
	if (host_ask("unloadnpc", 0, 0, name) == 0) {
		clif_displaymessage(fd, msg_txt(sd, 111)); // This NPC doesn't exist.
		return -1;
	}
	clif_displaymessage(fd, msg_txt(sd, 112)); // Npc Disabled.
	return 0;
}
static int32 atcommand_addwarp(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	char mapname[MAP_NAME_LENGTH_EXT], warpname[NPC_NAME_LENGTH], output[CHAT_SIZE_MAX];
	int16 x, y;
	if (message == nullptr || *message == '\0' || sscanf(message, "%15s %6hd %6hd %49[^\n]", mapname, &x, &y, warpname) < 4) {
		clif_displaymessage(fd, msg_txt(sd, 1156)); // Usage: @addwarp <mapname> <X> <Y> <npc name>
		return -1;
	}
	uint16 m = mapindex_name2id(mapname);
	if (m == 0) {
		sprintf(output, msg_txt(sd, 1157), mapname); // Unknown map '%s'.
		clif_displaymessage(fd, output);
		return -1;
	}
	if (host_ask("addwarp", (int64)sd->x << 16 | sd->y, (int64)m << 32 | (int64)x << 16 | y, warpname) == 0)
		return -1;
	sprintf(output, msg_txt(sd, 1158), warpname); // New warp NPC '%s' created.
	clif_displaymessage(fd, output);
	return 0;
}

// What concerns an account or character, which may be offline. The answer
// comes through host_account_answer.
void host_account(const char* what, int32 by, int32 group, int64 number, const char* name, const char* text);
int32 host_group_of(int32 aid) {
	map_session_data* sd = map_id2sd(aid);
	return sd != nullptr ? sd->group_id : 99;
}
int32 chrif_req_login_operation(int32 aid, const char* character_name, enum chrif_req_op operation_type, int32 timediff, int32 val1, int32 val2) {
	const char* what = "";
	switch (operation_type) {
		case CHRIF_OP_LOGIN_BLOCK: what = "block"; break;
		case CHRIF_OP_LOGIN_BAN: what = "ban"; break;
		case CHRIF_OP_LOGIN_UNBLOCK: what = "unblock"; break;
		case CHRIF_OP_LOGIN_UNBAN: what = "unban"; break;
		case CHRIF_OP_LOGIN_CHANGESEX: what = "changesex"; break;
		case CHRIF_OP_CHANGECHARSEX: what = "changecharsex"; break;
		default: return 0;
	}
	// The rules themselves ban with the account 0 or -1.
	host_account(what, max(aid, 0), aid > 0 ? host_group_of(aid) : 99, timediff, character_name, "");
	return 0;
}
int32 chrif_req_charban(int32 aid, const char* character_name, int32 timediff) {
	host_account("charban", max(aid, 0), aid > 0 ? host_group_of(aid) : 99, timediff, character_name, "");
	return 0;
}
int32 chrif_req_charunban(int32 aid, const char* character_name) {
	host_account("charunban", max(aid, 0), aid > 0 ? host_group_of(aid) : 99, 0, character_name, "");
	return 0;
}
int32 chrif_changesex(map_session_data* sd, bool change_account) {
	clif_displaymessage(sd->fd, msg_txt(sd, 408)); // Need disconnection to perform change-sex request...
	host_account(change_account ? "changesex" : "changecharsex", 0, 99, 0, sd->status.name, "");
	return 0;
}
int32 chrif_changeemail(int32 id, const char* actual_email, const char* new_email) {
	host_account("email", id, 0, 0, actual_email, new_email);
	return 0;
}
int32 intif_request_accinfo(int32 u_fd, int32 aid, int32 group_lv, char* query) {
	host_account("accinfo", aid, host_group_of(aid), 0, query, "");
	return 1;
}
// `answer` is a number of the original packet, see chrif_ack_login_req.
void host_account_answer(int32 aid, int32 type, int32 answer, int32 d, const char* name) {
	if (map_id2sd(aid) != nullptr)
		chrif_ack_login_req(aid, name, type, answer);
}
// A line break in it stands for the name of a class.
void host_account_line(int32 aid, int32 class_, int32 c, int32 d, const char* text) {
	map_session_data* sd = map_id2sd(aid);
	if (sd == nullptr)
		return;
	std::string line = text;
	size_t at = line.find("\n");
	if (at != std::string::npos)
		line = line.substr(0, at) + job_name(class_) + line.substr(at + 1);
	clif_displaymessage(sd->fd, line.c_str());
}
int32 buildin_logmes(struct script_state* st) {
	const char* text = script_getstr(st, 2);
	map_session_data* sd = map_id2sd(st->rid);
	npc_data* nd = map_id2nd(st->oid);
	if (sd != nullptr)
		host_log_npc(sd->status.name, sd->m, text);
	else if (nd != nullptr)
		host_log_npc(nd->name, nd->m, text);
	return SCRIPT_CMD_SUCCESS;
}

// Asks and announcements for everyone who has a right.
int32 intif_wis_message_to_gm(char* wisp_name, int32 permission, char* mes) {
	host_everywhere("host_to_masters", permission, 0, 0, 0, (std::string(wisp_name) + "\n" + mes).c_str());
	return 1;
}
void host_to_masters(int32 permission, int32 b, int32 c, int32 d, const char* text) {
	const char* end = strchr(text, '\n');
	if (end == nullptr)
		return;
	std::string name = std::string(text).substr(0, end - text);
	std::string message = end + 1;
	struct s_mapiterator* iter = mapit_getallusers();
	for (map_session_data* sd = (map_session_data*)mapit_first(iter); mapit_exists(iter); sd = (map_session_data*)mapit_next(iter)) {
		if (pc_has_permission(sd, (enum e_pc_permission)permission))
			clif_wis_message(sd, name.c_str(), message.c_str(), message.size() + 1, 0);
	}
	mapit_free(iter);
}

// Day and night come for the whole server.
void host_night_all(int32 night, int32 asked, int32 c, int32 d, const char* text) {
	if (night_flag == night)
		return;
	night_flag = night;
	map_foreachpc(pc_daynight_timer_sub);
}
int32 host_turn(int32 night, int32 asked) {
	if (night_flag == night)
		return 0;
	int32 text = night != 0 ? (asked != 0 ? 59 : 503) : (asked != 0 ? 60 : 502);
	const char* message = msg_txt(nullptr, text);
	intif_broadcast(message, strlen(message) + 1, BC_DEFAULT);
	host_ask("night", night, 0, "");
	host_everywhere("host_night_all", night, asked, 0, 0, "");
	host_night_all(night, asked, 0, 0, "");
	return 0;
}
TIMER_FUNC(map_day_timer) { return data == 0 && battle_config.day_duration <= 0 ? 0 : host_turn(0, data); }
TIMER_FUNC(map_night_timer) { return data == 0 && battle_config.night_duration <= 0 ? 0 : host_turn(1, data); }

// Commands that scripts bring, known on every map.
int32 buildin_bindatcmd(struct script_state* st) {
	const char* name = script_getstr(st, 2);
	if (*name == atcommand_symbol || *name == charcommand_symbol)
		name++;
	int32 level = script_hasdata(st, 4) ? script_getnum(st, 4) : 0;
	int32 level2 = script_hasdata(st, 5) ? script_getnum(st, 5) : 100;
	host_ask("bind", level, level2, (std::string(name) + "\n" + script_getstr(st, 3)).c_str());
	return SCRIPT_CMD_SUCCESS;
}
int32 buildin_unbindatcmd(struct script_state* st) {
	const char* name = script_getstr(st, 2);
	if (*name == atcommand_symbol || *name == charcommand_symbol)
		name++;
	script_pushint(st, host_ask("unbind", 0, 0, name));
	return SCRIPT_CMD_SUCCESS;
}
void host_forget_bindings() {
	atcmd_binding_count = 0;
	atcmd_binding = nullptr;
}
void host_bind(const char* name, const char* event, int32 level, int32 level2) {
	struct atcmd_binding_data** all = nullptr;
	CREATE(all, struct atcmd_binding_data*, atcmd_binding_count + 1);
	for (int32 i = 0; i < atcmd_binding_count; i++)
		all[i] = atcmd_binding[i];
	struct atcmd_binding_data* made = new atcmd_binding_data();
	all[atcmd_binding_count] = made;
	atcmd_binding = all;
	safestrncpy(made->command, name, 50);
	safestrncpy(made->npc_event, event, EVENT_NAME_LENGTH);
	made->level = level;
	made->level2 = level2;
	atcmd_binding_count++;
}
int32 npc_do_atcmd_event(map_session_data* sd, const char* command, const char* message, const char* eventname) {
	return host_ask("event", sd->id, 0, (std::string(eventname) + "\n" + command + "\n" + message).c_str());
}
// The original keeps these in texts, which end at the first 0.
void atcommand_db_load_groups() {
	DBIterator* iter = db_iterator(atcommand_db);
	for (AtCommandInfo* cmd = (AtCommandInfo*)dbi_first(iter); dbi_exists(iter); cmd = (AtCommandInfo*)dbi_next(iter)) {
		int32* at = nullptr;
		int32* others = nullptr;
		CREATE(at, int32, player_group_db.size());
		CREATE(others, int32, player_group_db.size());
		for (auto& it : player_group_db) {
			at[it.second->index] = it.second->can_use_command(cmd->command, COMMAND_ATCOMMAND) ? 1 : 0;
			others[it.second->index] = it.second->can_use_command(cmd->command, COMMAND_CHARCOMMAND) ? 1 : 0;
		}
		cmd->at_groups = at;
		cmd->char_groups = others;
	}
	dbi_destroy(iter);
}

void host_enable_spy(int32 on) { enable_spy = on; }
// As in the original, whose file is not read.
std::string base62_encode(uint32 val) {
	const std::string digits = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
	std::string result = "";
	while (val != 0) {
		result = digits.substr(val % 62, 1) + result;
		val /= 62;
	}
	return result;
}
std::string string_left_pad(const std::string& original, char padding, size_t num) {
	std::string all = original;
	std::string one = "0";
	one[0] = padding;
	while (all.length() < num)
		all = one + all;
	return all;
}

// Any NPC but shops. What can change comes with host_npc_now.
npc_data* host_npc(int32 id, bool portal, const char* name, const char* exname, int32 m, int32 xs, int32 ys) {
	npc_data* nd = new npc_data();
	nd->id = id;
	nd->type = BL_NPC;
	nd->subtype = portal ? NPCTYPE_WARP : NPCTYPE_SCRIPT;
	nd->m = m;
	safestrncpy(nd->name, name, sizeof(nd->name));
	safestrncpy(nd->exname, exname, sizeof(nd->exname));
	if (portal) {
		nd->u.warp.xs = xs;
		nd->u.warp.ys = ys;
	} else {
		nd->u.scr.xs = xs;
		nd->u.scr.ys = ys;
	}
	host_npc_unit(nd);
	return nd;
}
// What an NPC needs to walk and to be dressed.
void host_npc_unit(npc_data* nd) {
	nd->prev = nd;
	nd->speed = DEFAULT_NPC_WALK_SPEED;
	nd->size = SZ_SMALL;
	unit_dataset(nd);
}
// Whether players who come see more of it than the map shows.
bool host_npc_has_more(npc_data* nd) {
	return nd->chat_id != 0 || nd->size != SZ_SMALL || DIFF_TICK(nd->progressbar.timeout, gettick()) > 0 || nd->sc_display_count > 0 || !nd->ud.hatEffects.empty();
}
void host_npc_more(map_session_data* sd, npc_data* nd) {
	if (nd->chat_id != 0) {
		chat_data* cd = map_id2cd(nd->chat_id);
		if (cd != nullptr)
			clif_dispchat(*cd);
	}
	if (nd->size == SZ_BIG)
		clif_specialeffect_single(nd, EF_GIANTBODY2, sd->fd);
	else if (nd->size == SZ_MEDIUM)
		clif_specialeffect_single(nd, EF_BABYBODY2, sd->fd);
	clif_efst_status_change_sub(sd, nd, SELF);
	if (DIFF_TICK(nd->progressbar.timeout, gettick()) > 0)
		clif_progressbar_npc(nd, sd);
	clif_hat_effects(*nd, SELF, *sd);
}
void host_npc_bar(npc_data* nd, int32 color, int32 seconds) {
	nd->progressbar.timeout = gettick() + seconds * 1000;
	nd->progressbar.color = color;
	clif_progressbar_npc_area(nd);
}
void host_npc_gone(npc_data* nd) {
	if (nd->chat_id != 0)
		chat_deletenpcchat(nd);
	map_remove_questinfo(nd->m, nd);
	if (nd->ud.walktimer != INVALID_TIMER)
		delete_timer(nd->ud.walktimer, unit_walktoxy_timer);
	if (nd->ud.skilltimer != INVALID_TIMER)
		delete_timer(nd->ud.skilltimer, skill_castend_id);
}
void host_npc_now(npc_data* nd, int32 x, int32 y, int32 dir, int32 class_, int32 hidden, int32 cloaked) {
	nd->x = x;
	nd->y = y;
	nd->ud.dir = dir;
	if (nd->class_ != class_ || nd->vd.look[LOOK_BASE] == 0) {
		nd->class_ = class_;
		if (class_ >= 0)
			status_set_viewdata(nd, class_);
	}
	nd->sc.option = (hidden != 0 ? OPTION_HIDE : 0) | (cloaked != 0 ? OPTION_CLOAK : 0);
	nd->is_invisible = hidden != 0;
}
bool npc_enable_target(npc_data& nd, uint32 char_id, e_npcv_status flag) {
	host_ask("npc", nd.id, flag, "");
	return true;
}
bool npc_movenpc(npc_data* nd, int16 x, int16 y) {
	if (nd->m < 0 || map_getcell(nd->m, x, y, CELL_CHKNOPASS))
		return true;
	host_ask("npc", nd->id, 0, (std::to_string(x) + " " + std::to_string(y)).c_str());
	return false;
}
static int32 atcommand_mapinfo(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	struct map_data* data = map_getmapdata(host_map);
	data->users = host_ask("here", 0, 0, "");
	data->npc_num = min(host_ask("npcs", 0, 0, ""), MAX_NPC_PER_MAP);
	for (int32 i = 0; i < data->npc_num; i++)
		data->npc[i] = map_id2nd(host_ask("npc_at", i, 0, ""));
	return atcommand_original_mapinfo(fd, sd, command, message);
}

bool map_getmapflag_name(enum e_mapflag mapflag, char* output) {
	strcpy(output, host_text("flag", mapflag));
	return output[0] != '\0';
}
// Flags of maps, which other maps and scripts know too.
bool map_setmapflag_sub(int16 m, enum e_mapflag mapflag, bool status, union u_mapflag_args* args) {
	char name[50];
	name[0] = '\0';
	map_getmapflag_name(mapflag, name);
	std::string text = std::string(name) + " ";
	if (mapflag == MF_NOSAVE && args != nullptr)
		text = text + map_mapid2mapname(args->nosave.map) + "," + std::to_string(args->nosave.x) + "," + std::to_string(args->nosave.y);
	else
		text = text + std::to_string(args != nullptr && args->flag_val != 0 ? args->flag_val : 1);
	if (m != host_map) {
		host_ask("flag", m, status, text.c_str());
		return true;
	}
	bool done = original_map_setmapflag_sub(m, mapflag, status, args);
	if (done)
		host_ask("flag", m, status, text.c_str());
	return done;
}
void host_change_flag(struct map_data* data, int32 flag, bool status, int32 value, const char* text) {
	union u_mapflag_args args = {};
	if (flag == MF_NOSAVE && status) {
		char name[MAP_NAME_LENGTH_EXT];
		int16 x = 0, y = 0;
		if (sscanf(text, "%15[^,],%6hd,%6hd", name, &x, &y) < 1 || strcmpi(name, "SavePoint") == 0) {
			args.nosave.map = 0;
		} else {
			args.nosave.map = mapindex_name2id(name);
			args.nosave.x = x;
			args.nosave.y = y;
		}
	} else {
		args.flag_val = value;
	}
	original_map_setmapflag_sub(data->m, (enum e_mapflag)flag, status, &args);
}

void pc_group_pc_load(map_session_data* sd) {
	original_pc_group_pc_load(sd);
	host_rights(sd->id, sd->group_id);
}
void clif_refresh(map_session_data* sd) {
	original_clif_refresh(sd);
	host_ask("refresh", sd->id, 0, "");
}

// What `battle_adjust_conf` does, but only to the setting that was read again:
// it converts some, and must not do that twice.
void host_adjust_setting(const char* name) {
	int32* speeds[4] = { &battle_config.max_aspd, &battle_config.max_third_aspd, &battle_config.max_summoner_aspd, &battle_config.max_extended_aspd };
	const char* names[4] = { "max_aspd", "max_third_aspd", "max_summoner_aspd", "max_extended_aspd" };
	for (int32 i = 0; i < 4; i++) {
		if (strcmpi(name, names[i]) == 0)
			*speeds[i] = (AMOTION_ZERO_ASPD - *speeds[i] * AMOTION_INTERVAL) * AMOTION_DIVIDER_PC;
	}
	if (strcmpi(name, "max_walk_speed") == 0)
		battle_config.max_walk_speed = 100 * DEFAULT_WALK_SPEED / battle_config.max_walk_speed;
	if (strcmpi(name, "max_cart_weight") == 0)
		battle_config.max_cart_weight *= 10;
	if (battle_config.max_def > 100 && !battle_config.weapon_defense_type)
		battle_config.max_def = 100;
	battle_config.min_hitrate = min(battle_config.min_hitrate, battle_config.max_hitrate);
	battle_config.pet_max_atk1 = min(battle_config.pet_max_atk1, battle_config.pet_max_atk2);
	if (battle_config.day_duration && battle_config.day_duration < 60000)
		battle_config.day_duration = 60000;
	if (battle_config.night_duration && battle_config.night_duration < 60000)
		battle_config.night_duration = 60000;
	// Not there for our client.
	if (strcmpi(name, "feature.auction") == 0)
		battle_config.feature_auction = 0;
}
// A setting that changes while the server runs, on all maps. The first number
// tells whether it is from a file.
void host_setting_all(int32 from_file, int32 b, int32 c, int32 d, const char* text) {
	const char* end = strchr(text, '\n');
	if (end == nullptr)
		return;
	std::string name = std::string(text).substr(0, end - text);
	if (from_file && strcmpi(name.c_str(), "enable_spy") == 0)
		host_enable_spy(config_switch(end + 1));
	else if (original_battle_set_value(name.c_str(), end + 1) != 0 && from_file)
		host_adjust_setting(name.c_str());
}
// `setbattleflag` with its third argument. Reading the monsters again is work
// for the background.
void mob_reload() {
	host_ask("files", 0, 0, "reloadmobdb later");
}
int32 battle_set_value(const char* w1, const char* w2) {
	int32 done = original_battle_set_value(w1, w2);
	// Before the maps start this comes from the files.
	if (done != 0 && char_fd == HOST_HUB) {
		std::string text = std::string(w1) + "\n" + w2;
		host_ask("setting", 0, 0, text.c_str());
		host_everywhere("host_setting_all", 0, 0, 0, 0, text.c_str());
	}
	return done;
}

// The original reads these from the database.
static bool host_roulette_row(char* str[], size_t columns, size_t current) {
	int32 level = atoi(str[0]), amount = atoi(str[2]), flag = atoi(str[3]);
	t_itemid item_id = strtoul(str[1], nullptr, 10);
	if (level < 1 || level > MAX_ROULETTE_LEVEL || rd.items[level - 1] >= MAX_ROULETTE_COLUMNS - level + 1) {
		ShowWarning("roulette: there is no place for item %u in level %d\n", item_id, level);
		return false;
	}
	if (!item_db.exists(item_id)) {
		ShowWarning("roulette: Unknown item ID '%u' in level '%d'\n", item_id, level);
		return false;
	}
	if (amount < 1 || amount > MAX_AMOUNT || flag < 0 || flag > 1) {
		ShowWarning("roulette: Unsupported amount '%d' or flag '%d' for item ID '%u' in level '%d'\n", amount, flag, item_id, level);
		return false;
	}
	int32 at = rd.items[level - 1];
	rd.nameid[level - 1][at] = item_id;
	rd.qty[level - 1][at] = amount;
	rd.flag[level - 1][at] = flag;
	rd.items[level - 1] = at + 1;
	return true;
}
bool itemdb_parse_roulette_db(void) {
	for (int32 i = 0; i < MAX_ROULETTE_LEVEL; i++) {
		rd.items[i] = 0;
		CREATE(rd.nameid[i], t_itemid, MAX_ROULETTE_COLUMNS);
		CREATE(rd.qty[i], uint16, MAX_ROULETTE_COLUMNS);
		CREATE(rd.flag[i], int32, MAX_ROULETTE_COLUMNS);
	}
	sv_readdb("db", "roulette_db.txt", ',', 4, 4, 1000, &host_roulette_row, false);
	for (int32 i = 0; i < MAX_ROULETTE_LEVEL; i++) {
		int32 limit = MAX_ROULETTE_COLUMNS - i;
		if (rd.items[i] < limit)
			ShowWarning("roulette: Level %d has %d items, %d are required. Filling with Apples...\n", i + 1, rd.items[i], limit);
		for (int32 j = rd.items[i]; j < limit; j++) {
			rd.nameid[i][j] = ITEMID_APPLE;
			rd.qty[i][j] = 1;
			rd.flag[i][j] = 0;
		}
		rd.items[i] = limit;
	}
	return true;
}

const char* get_svn_revision(void) { return "?"; }
const char* get_git_hash(void) { return host_text("revision", 0); }
#define UNKNOWN_VERSION '?'
void pc_show_version(map_session_data* sd) {
	std::string text = std::string("Rusthena ") + host_text("version", 0) + ", with the rules of rAthena " + get_git_hash();
	clif_displaymessage(sd->fd, text.c_str());
}

static void host_command_columns(int32 fd, const std::vector<std::string>& names) {
	std::string line = "";
	for (const auto& name : names) {
		if (line.size() + name.size() >= CHATBOX_SIZE) {
			clif_displaymessage(fd, line.c_str());
			line = "";
		}
		line = line + name;
		do {
			line = line + " ";
		} while (line.size() % 10 != 0);
	}
	if (line.size() > 0)
		clif_displaymessage(fd, line.c_str());
}
static void atcommand_commands_sub(map_session_data* sd, const int32 fd, AtCommandType type) {
	char output[CHAT_SIZE_MAX];
	std::vector<std::string> names;
	clif_displaymessage(fd, msg_txt(sd, 273)); // "Commands available:"
	DBIterator* iter = db_iterator(atcommand_db);
	for (AtCommandInfo* cmd = (AtCommandInfo*)dbi_first(iter); dbi_exists(iter); cmd = (AtCommandInfo*)dbi_next(iter)) {
		if ((type == COMMAND_CHARCOMMAND ? cmd->char_groups[sd->group->index] : cmd->at_groups[sd->group->index]) != 0)
			names.push_back(cmd->command);
	}
	dbi_destroy(iter);
	host_command_columns(fd, names);

	std::vector<std::string> bound;
	int32 level = pc_get_group_level(sd);
	for (int32 i = 0; i < atcmd_binding_count; i++) {
		if (level >= (type == COMMAND_CHARCOMMAND ? atcmd_binding[i]->level2 : atcmd_binding[i]->level))
			bound.push_back(atcmd_binding[i]->command);
	}
	if (!bound.empty()) {
		clif_displaymessage(fd, "-----------------");
		clif_displaymessage(fd, msg_txt(sd, 509)); // Script-bound commands:
		host_command_columns(fd, bound);
	}
	sprintf(output, msg_txt(sd, 274), names.size() + bound.size()); // "%d commands found."
	clif_displaymessage(fd, output);
}

struct host_camera {
	int16 packetType;
	uint8 show;
	float range;
	float rotation;
	float latitude;
} __attribute__((packed));
void clif_camerainfo(const map_session_data* sd, bool show, float range, float rotation, float latitude) {
	struct host_camera p = {};
	p.packetType = 0xa78;
	p.show = show;
	p.range = range;
	p.rotation = rotation;
	p.latitude = latitude;
	clif_send(&p, sizeof(p), sd, SELF);
}
float host_float(uint32 bits) {
	int32 exponent = (bits >> 23) & 0xff;
	if (exponent == 0 || exponent == 0xff)
		return 0;
	double value = (1.0 + (bits & 0x7fffff) / 8388608.0) * pow(2.0, exponent - 127);
	return (bits >> 31) != 0 ? -value : value;
}
#define RFIFOF(fd, pos) host_float(RFIFOL(fd, pos))

void clif_authfail_fd(int32 fd, int32 type) {
	if (map_id2sd(fd) == nullptr)
		return;
	PACKET_SC_NOTIFY_BAN packet = {};
	packet.packetType = HEADER_SC_NOTIFY_BAN;
	packet.errorCode = type;
	clif_send(&packet, sizeof(packet), map_id2sd(fd), SELF);
	set_eof(fd);
}

const std::vector<spawn_info> mob_get_spawns(uint16 mob_id) {
	std::vector<spawn_info> all;
	int32 count = host_ask("spawns", mob_id, 0, "");
	for (int32 i = 0; i < count; i++) {
		int64 one = host_ask("spawn", mob_id, i, "");
		struct spawn_info spawn;
		spawn.mapindex = one >> 32;
		spawn.qty = min(one & 0xffffffff, UINT16_MAX);
		all.push_back(spawn);
	}
	return all;
}
bool mob_has_spawn(uint16 mob_id) { return host_ask("spawns", mob_id, 0, "") > 0; }

static int32 atcommand_autotrade(const int32 fd, map_session_data* sd, const char* command, const char* message) {
	return host_ask("autotrade", sd->id, message != nullptr ? atoi(message) : 0, "") != 0 ? 0 : -1;
}

void map_resize(std::map<int64, void*>& map, size_t size) {
	std::vector<int64> gone;
	size_t at = 0;
	for (auto& it : map) {
		if (at >= size)
			gone.push_back(it.first);
		at++;
	}
	for (int64 key : gone)
		map.erase(key);
}
bool host_npc_silences(map_session_data* sd) {
	return battle_config.atcommand_disable_npc && !pc_has_permission(sd, PC_PERM_ENABLE_COMMAND);
}
// Seconds to answer an NPC; 0 is forever.
int32 host_dialogue_limit(map_session_data* sd, int32 kind) {
#ifdef SECURE_NPCTIMEOUT
	if (sd->state.ignoretimeout)
		return 0;
	if (kind == NPCT_INPUT)
		return NPC_SECURE_TIMEOUT_INPUT;
	return kind == NPCT_MENU ? NPC_SECURE_TIMEOUT_MENU : NPC_SECURE_TIMEOUT_NEXT;
#else
	return 0;
#endif
}
void host_quest_icons(map_session_data* sd) {
	if (map_getmapdata(sd->m)->qi_npc.size() != sd->qi_display.size())
		pc_show_questinfo_reinit(sd);
	pc_show_questinfo(sd);
}
// Players may be there before the script of the NPC starts, as after a reload.
int32 buildin_questinfo(struct script_state* st) {
	int32 result = buildin_original_questinfo(st);
	npc_data* nd = map_id2nd(st->oid);
	if (nd == nullptr)
		return result;
	struct s_mapiterator* iter = mapit_getallusers();
	for (map_session_data* sd = (TBL_PC*)mapit_first(iter); mapit_exists(iter); sd = (TBL_PC*)mapit_next(iter)) {
		if (sd->m == nd->m)
			host_quest_icons(sd);
	}
	mapit_free(iter);
	return result;
}
// The player in this argument by the account, or whoever is attached.
map_session_data* host_player_anywhere(int32 account);
static bool script_accid2sd_(struct script_state* st, uint8 loc, map_session_data** sd, const char* func) {
	if (!script_hasdata(st, loc))
		return script_rid2sd_(st, sd, func);
	*sd = host_player_anywhere(script_getnum(st, loc));
	return *sd != nullptr;
}
static bool script_mapid2sd_(struct script_state* st, uint8 loc, map_session_data** sd, const char* func) {
	return script_accid2sd_(st, loc, sd, func);
}
// Players of a party (1), a guild (2) or all (4), on one map or all.
void host_recover(int32 type, int32 id, int32 m, int32 revive, const char* text) {
	struct s_mapiterator* iter = mapit_getallusers();
	for (map_session_data* sd = (TBL_PC*)mapit_first(iter); mapit_exists(iter); sd = (TBL_PC*)mapit_next(iter)) {
		if ((m && sd->m != m) || (type == 1 && sd->status.party_id != id) || (type == 2 && sd->status.guild_id != id))
			continue;
		recovery_sub(sd, revive);
	}
	mapit_free(iter);
}
int32 buildin_recovery(struct script_state* st) {
	map_session_data* sd = nullptr;
	int32 type = script_getnum(st, 2), id = 0, m = 0;
	int32 revive = script_hasdata(st, 4) ? script_getnum(st, 4) : 1;
	if (type == 0) {
		if (script_charid2sd_(st, 3, &sd, __FUNCTION__))
			recovery_sub(sd, revive);
		return SCRIPT_CMD_SUCCESS;
	}
	if (type < 0 || type > 4) {
		ShowWarning("script: buildin_recovery: Invalid type %d\n", type);
		script_pushint(st, -1);
		return SCRIPT_CMD_FAILURE;
	}
	if (type == 1 || type == 2) {
		if (script_hasdata(st, 5) && (m = map_mapname2mapid(script_getstr(st, 5))) < 1)
			return SCRIPT_CMD_FAILURE;
		if (script_hasdata(st, 3))
			id = script_getnum(st, 3);
		else if (script_rid2sd_(st, &sd, __FUNCTION__))
			id = type == 1 ? sd->status.party_id : sd->status.guild_id;
		if (id == 0)
			return SCRIPT_CMD_SUCCESS;
	} else if (type == 3) {
		if (script_hasdata(st, 3))
			m = map_mapname2mapid(script_getstr(st, 3));
		else if (script_rid2sd_(st, &sd, __FUNCTION__))
			m = sd->m;
		if (m < 1)
			return SCRIPT_CMD_FAILURE;
	} else if (script_hasdata(st, 3) && script_isint(st, 3))
		revive = script_getnum(st, 3);
	host_everywhere("host_recover", type, id, m, revive, "");
	script_pushint(st, 1);
	return SCRIPT_CMD_SUCCESS;
}
