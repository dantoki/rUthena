// Battlegrounds. The teams and the queue are kept once for all maps, by the
// server itself; see battleground.rs. What is here in `bg_team_db` are copies,
// with only those members who are on this map.
int64 host_bg(const char* what, int64 a, int64 b, int64 c, int64 d, const char* text);
void host_bg_look();
enum e_host_bg {
	HOST_BG_LOBBY = 1,
	HOST_BG_FINISHED,
	HOST_BG_LATE,
	HOST_BG_NO_WARP,
	HOST_BG_DELAYED,
	HOST_BG_BEGINS,
	HOST_BG_CALLED,
	HOST_BG_SAID,
	HOST_BG_INVITED,
};
#define HOST_BG_DELAY 60000

// Running any rule is enough to hear what is new.
void host_bg_wake(int32 a, int32 b, int32 c, int32 d, const char* text) {}
std::string host_bg_line(const char* text, int32 line) {
	for (; line > 0 && *text; text++) {
		if (*text == '\n')
			line--;
	}
	const char* end = strchr(text, '\n');
	return end == nullptr ? std::string(text) : std::string(text).substr(0, end - text);
}
// A team as it is now.
void host_bg_team(int32 id, int32 mapindex, int32 x, int32 y, const char* events) {
	std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, id);
	if (team == nullptr) {
		team = std::make_shared<s_battleground_data>();
		team->id = id;
		bg_team_db[id] = team;
	}
	team->cemetery.map = mapindex;
	team->cemetery.x = x;
	team->cemetery.y = y;
	team->logout_event = host_bg_line(events, 0);
	team->die_event = host_bg_line(events, 1);
	team->active_event = host_bg_line(events, 2);
}
// Takes a player out of the copy of the team.
void host_bg_out(map_session_data* sd) {
	if (sd->bg_id == 0)
		return;
	std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, sd->bg_id);
	bg_send_dot_remove(sd);
	sd->bg_id = 0;
	if (team == nullptr)
		return;
	for (auto member = team->members.begin(); member != team->members.end(); member++) {
		if (member->sd == sd) {
			team->members.erase(member);
			return;
		}
	}
}
// All teams there are; others have ended.
void host_bg_only(std::vector<int64>& teams) {
	std::vector<int32> gone;
	for (const auto& entry : bg_team_db) {
		bool found = false;
		for (int64 id : teams) {
			if (id == entry.first)
				found = true;
		}
		if (!found)
			gone.push_back(entry.first);
	}
	for (int32 id : gone) {
		std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, id);
		while (!team->members.empty())
			host_bg_out(team->members.back().sd);
		bg_team_db.erase(id);
	}
}
// The team and the queue a player here is in, and whether the team is new.
void host_bg_member(map_session_data* sd, int32 id, bool joins, int32 queue) {
	sd->bg_queue_id = queue;
	if (sd->bg_id == id)
		return;
	host_bg_out(sd);
	std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, id);
	if (team == nullptr)
		return;
	s_battleground_member_data member = {};
	member.sd = sd;
	member.x = sd->x;
	member.y = sd->y;
	sd->bg_id = id;
	team->members.push_back(member);
	if (!joins)
		return;
	guild_send_dot_remove(sd);
	for (const auto& other : team->members) {
		if (other.sd != sd)
			clif_hpmeter_single(*sd, other.sd->id, other.sd->battle_status.hp, other.sd->battle_status.max_hp);
	}
	clif_bg_hp(sd);
	clif_bg_xy(sd);
}

int32 bg_create(uint16 mapindex, s_battleground_team* team) {
	std::string events = std::string(team->quit_event.c_str()) + "\n" + team->death_event.c_str() + "\n" + team->active_event.c_str();
	int32 id = host_bg("create", mapindex, team->warp_x, team->warp_y, 0, events.c_str());
	host_bg_look();
	return id;
}
bool bg_team_delete(int32 bg_id) {
	bool done = host_bg("delete", bg_id, 0, 0, 0, "") != 0;
	host_bg_look();
	return done;
}
bool bg_team_join(int32 bg_id, map_session_data* sd, bool is_queue) {
	if (sd == nullptr || sd->bg_id || !host_bg("join", sd->id, bg_id, is_queue, 0, ""))
		return false;
	host_bg_look();
	return true;
}
bool bg_team_warp(int32 bg_id, uint16 mapindex, int16 x, int16 y) {
	int64 count = host_bg("count", bg_id, 0, 0, 0, "");
	if (count < 0)
		return false;
	std::vector<int32> members;
	for (int64 i = 0; i < count; i++)
		members.push_back(host_bg("member", bg_id, i, 0, 0, ""));
	for (int32 id : members) {
		map_session_data* sd = map_id2sd(id);
		if (sd != nullptr)
			pc_setpos(sd, mapindex, x, y, CLR_TELEPORT);
		else
			host_bg("tell", id, HOST_BG_CALLED, mapindex, x << 16 | y, "");
	}
	return true;
}
void host_bg_say(int32 bg_id, int32 src_id, const char* name, const char* mes, size_t len) {
	std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, bg_id);
	if (team != nullptr)
		clif_bg_message(team.get(), src_id, name, mes, len);
	int64 count = host_bg("count", bg_id, 0, 0, 0, "");
	for (int64 i = 0; i < count; i++) {
		int32 id = host_bg("member", bg_id, i, 0, 0, "");
		if (map_id2sd(id) == nullptr)
			host_bg("tell", id, HOST_BG_SAID, bg_id, src_id, (std::string(name) + "\n" + mes).c_str());
	}
}
void bg_send_message(const map_session_data* sd, const char* mes, size_t len) {
	if (sd->bg_id != 0)
		host_bg_say(sd->bg_id, sd->id, sd->status.name, mes, len);
}
// Where a member goes who leaves a battle that began in the queue.
void host_bg_return(map_session_data* sd, int32 mapindex, int32 x, int32 y) {
	if (!battle_config.feature_bgqueue)
		return;
	if (mapindex == 0 || map_getmapflag(map_mapindex2mapid(mapindex), MF_NOSAVE)) {
		mapindex = mapindex_name2id(sd->status.save_point.map);
		x = sd->status.save_point.x;
		y = sd->status.save_point.y;
	}
	pc_setpos(sd, mapindex, x, y, CLR_TELEPORT);
}
int32 host_bg_leave(map_session_data* sd, bool quit, bool deserter, bool returns) {
	if (sd == nullptr || sd->bg_id == 0)
		return -1;
	int32 bg_id = sd->bg_id;
	int32 mapindex = host_bg("entry", sd->id, 0, 0, 0, ""), x = host_bg("entry", sd->id, 1, 0, 0, ""), y = host_bg("entry", sd->id, 2, 0, 0, "");
	std::string logout_event;
	std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, bg_id);
	if (team != nullptr)
		logout_event = team->logout_event;
	int32 left = host_bg("leave", sd->id, 0, 0, 0, "");
	host_bg_look();
	if (left < 0)
		return -1;
	if (returns)
		host_bg_return(sd, mapindex, x, y);
	std::string output = std::string("Server: ") + sd->status.name + (quit ? " has quit the game..." : " is leaving the battlefield...");
	host_bg_say(bg_id, 0, "Server", output.c_str(), output.size() + 1);
	if (quit && !logout_event.empty())
		npc_event(sd, logout_event.c_str(), 0);
	if (deserter) {
		std::shared_ptr<s_battleground_type> bg = battleground_db.find(sd->bg_queue_id > 0 ? sd->bg_queue_id : bg_id);
		if (bg != nullptr)
			sc_start(nullptr, sd, SC_ENTRY_QUEUE_NOTIFY_ADMISSION_TIME_OUT, 100, 1, static_cast<t_tick>(bg->deserter_time) * 1000);
	}
	return left;
}
int32 bg_team_leave(map_session_data* sd, bool quit, bool deserter) {
	return host_bg_leave(sd, quit, deserter, true);
}
void host_bg_quit(map_session_data* sd) {
	host_bg_leave(sd, true, true, true);
	bg_queue_leave(sd, false);
}
// Once a second: the others see where a member is on their small map.
int32 bg_send_xy_timer_sub(std::shared_ptr<s_battleground_data> bg) {
	for (auto& member : bg->members) {
		map_session_data* sd = member.sd;
		if (sd->x != member.x || sd->y != member.y) {
			member.x = sd->x;
			member.y = sd->y;
			host_bg("stands", sd->id, sd->m, sd->x, sd->y, "");
			clif_bg_xy(sd);
		}
	}
	return 0;
}

// The queue. A kind of battleground has one, with the same number.
std::shared_ptr<s_battleground_queue> bg_search_queue(int32 queue_id) {
	int64 state = queue_id > 0 ? host_bg("state", queue_id, 0, 0, 0, "") : -1;
	if (state < 0)
		return nullptr;
	auto queue = std::make_shared<s_battleground_queue>();
	queue->queue_id = queue_id;
	queue->id = queue_id;
	queue->state = static_cast<e_queue_state>(state);
	// Only their number is asked for.
	queue->teama_members.resize(host_bg("size", queue_id, 0, 0, 0, ""));
	return queue;
}
void bg_queue_clear(std::shared_ptr<s_battleground_queue> queue, bool ended) {
	if (queue != nullptr && ended)
		host_bg("clear", queue->queue_id, 0, 0, 0, "");
	host_bg_look();
}
// The server looks at the time of invitations itself.
void pc_set_bg_queue_timer(map_session_data* sd) {}
void pc_delete_bg_queue_timer(map_session_data* sd) {}
bool bg_queue_leave(map_session_data* sd, bool apply_sc) {
	if (sd == nullptr || sd->bg_queue_id == 0)
		return false;
	sd->bg_queue_id = 0;
	if (!host_bg("unqueue", sd->id, 0, 0, 0, ""))
		return false;
	host_bg_look();
	if (apply_sc)
		sc_start(nullptr, sd, SC_ENTRY_QUEUE_APPLY_DELAY, 100, 1, HOST_BG_DELAY);
	return true;
}
// One of those a leader applied for, on the map where that player is.
void host_bg_take(std::shared_ptr<s_battleground_type> bg, map_session_data* sd, int32 side) {
	const char* name = bg->name.c_str();
	if (sd->bg_queue_id > 0 || !bg_queue_check_joinable(bg, sd, name))
		return;
	if (!host_bg("add", sd->id, bg->id, side, 0, "")) {
		clif_bg_queue_apply_result(BG_APPLY_RECONNECT, name, sd);
		return;
	}
	host_bg_look();
	clif_bg_queue_apply_result(BG_APPLY_ACCEPT, name, sd);
	clif_bg_queue_apply_notify(name, sd);
}
void host_bg_apply(const char* name, map_session_data* sd, std::vector<int32>& accounts) {
	std::shared_ptr<s_battleground_type> bg = bg_search_name(name);
	if (bg == nullptr || !bg_queue_check_joinable(bg, sd, name))
		return;
	std::string about = std::string(bg->name.c_str()) + "\n" + std::to_string(bg->required_players) + "\n" + std::to_string(bg->max_players) + "\n" + std::to_string(bg->start_delay);
	int32 side = host_bg("apply", bg->id, accounts.size(), rnd_chance(50, 100), bg->maps.size(), about.c_str());
	if (side == 0) {
		// The client applies again.
		clif_bg_queue_apply_result(BG_APPLY_RECONNECT, name, sd);
		return;
	}
	for (int32 id : accounts) {
		map_session_data* member = map_id2sd(id);
		if (member != nullptr)
			host_bg_take(bg, member, side);
		else
			host_bg("tell", id, HOST_BG_INVITED, bg->id, side, "");
	}
	host_bg("joined", bg->id, 0, 0, 0, "");
	host_bg_look();
}
void bg_queue_join_multi(const char* name, map_session_data* sd, std::vector<map_session_data*> list) {
	std::vector<int32> accounts;
	for (map_session_data* member : list)
		accounts.push_back(member->id);
	host_bg_apply(name, sd, accounts);
}
void bg_queue_join_party(const char* name, map_session_data* sd) {
	struct party_data* p = party_search(sd->status.party_id);
	std::shared_ptr<s_battleground_type> bg = bg_search_name(name);
	if (p == nullptr) {
		clif_bg_queue_apply_result(BG_APPLY_INVALID_APP, name, sd);
		return;
	}
	std::vector<int32> accounts;
	for (const auto& it : p->party.member) {
		if (it.leader && sd->status.char_id != it.char_id) {
			clif_bg_queue_apply_result(BG_APPLY_PARTYGUILD_LEADER, name, sd);
			return;
		}
		if (it.online)
			accounts.push_back(it.account_id);
	}
	if (bg == nullptr)
		clif_bg_queue_apply_result(BG_APPLY_INVALID_NAME, name, sd);
	else if (!bg->party)
		clif_bg_queue_apply_result(BG_APPLY_INVALID_APP, name, sd);
	else if (accounts.size() > bg->max_players)
		clif_bg_queue_apply_result(BG_APPLY_PLAYER_COUNT, name, sd);
	else
		host_bg_apply(name, sd, accounts);
}
void bg_queue_join_guild(const char* name, map_session_data* sd) {
	std::shared_ptr<s_battleground_type> bg = bg_search_name(name);
	if (!sd->guild) {
		clif_bg_queue_apply_result(BG_APPLY_INVALID_APP, name, sd);
		return;
	}
	if (strcmp(sd->status.name, sd->guild->guild.master) != 0) {
		clif_bg_queue_apply_result(BG_APPLY_PARTYGUILD_LEADER, name, sd);
		return;
	}
	std::vector<int32> accounts;
	for (int32 i = 0; i < sd->guild->guild.max_member; i++) {
		if (sd->guild->guild.member[i].online)
			accounts.push_back(sd->guild->guild.member[i].account_id);
	}
	if (bg == nullptr)
		clif_bg_queue_apply_result(BG_APPLY_INVALID_NAME, name, sd);
	else if (!bg->guild)
		clif_bg_queue_apply_result(BG_APPLY_INVALID_APP, name, sd);
	else if (accounts.size() > bg->max_players)
		clif_bg_queue_apply_result(BG_APPLY_PLAYER_COUNT, name, sd);
	else
		host_bg_apply(name, sd, accounts);
}
// Into a battle that already runs.
void host_bg_join_active(map_session_data* sd, std::shared_ptr<s_battleground_type> bg, s_battleground_map& map) {
	if (battle_config.bgqueue_nowarp_mapflag > 0 && map_getmapflag(sd->m, MF_NOWARP)) {
		clif_messagecolor(sd, color_table[COLOR_LIGHT_GREEN], msg_txt(sd, 337), false, SELF);
		bg_queue_leave(sd, true);
		clif_bg_queue_entry_init(sd);
		return;
	}
	s_battleground_team& side = host_bg("side", sd->id, 0, 0, 0, "") == 1 ? map.team1 : map.team2;
	int32 bg_id = static_cast<int32>(mapreg_readreg(add_str(side.bg_id_var.c_str())));
	if (host_bg("count", bg_id, 0, 0, 0, "") < 0) {
		bg_queue_leave(sd, true);
		clif_bg_queue_apply_result(BG_APPLY_RECONNECT, bg->name.c_str(), sd);
		clif_bg_queue_entry_init(sd);
		return;
	}
	clif_bg_queue_entry_init(sd);
	// Those who deserted it stay out.
	if (sd->sc.getSCE(SC_ENTRY_QUEUE_NOTIFY_ADMISSION_TIME_OUT)) {
		bg_queue_leave(sd, true);
		return;
	}
	if (bg_team_join(bg_id, sd, true))
		npc_event(sd, side.active_event.c_str(), 0);
}
void bg_queue_on_accept_invite(map_session_data* sd) {
	int32 id = sd->bg_queue_id;
	int64 state = host_bg("state", id, 0, 0, 0, ""), place = host_bg("place", id, 0, 0, 0, "");
	std::shared_ptr<s_battleground_type> bg = battleground_db.find(id);
	if (bg == nullptr || state < 0 || place < 0 || place >= bg->maps.size())
		return;
	s_battleground_map& map = bg->maps[place];
	clif_bg_queue_ack_lobby(true, mapindex_id2name(map.mapindex), mapindex_id2name(map.mapindex), sd);
	host_bg("accept", sd->id, battle_config.bgqueue_nowarp_mapflag, 0, 0, "");
	if (state == QUEUE_STATE_ACTIVE)
		host_bg_join_active(sd, bg, map);
	host_bg_look();
}
bool bg_queue_reservation(const char* name, bool state, bool ended) {
	uint16 mapindex = mapindex_name2id(name);
	for (auto& pair : battleground_db) {
		for (int32 i = 0; i < pair.second->maps.size(); i++) {
			if (pair.second->maps[i].mapindex == mapindex) {
				host_bg("reserve", pair.first, i, state, ended, "");
				host_bg_look();
				return true;
			}
		}
	}
	return false;
}
void host_bg_start(int32 id) {
	std::shared_ptr<s_battleground_type> bg = battleground_db.find(id);
	int64 place = host_bg("place", id, 0, 0, 0, "");
	if (bg == nullptr || place < 0 || place >= bg->maps.size()) {
		host_bg("clear", id, 0, 0, 0, "");
		return;
	}
	if (host_bg("purge", id, battle_config.bgqueue_nowarp_mapflag, 0, 0, ""))
		return;
	s_battleground_map& map = bg->maps[place];
	int32 team1 = bg_create(map.mapindex, &map.team1);
	int32 team2 = bg_create(map.mapindex, &map.team2);
	mapreg_setreg(add_str(map.team1.bg_id_var.c_str()), team1);
	mapreg_setreg(add_str(map.team2.bg_id_var.c_str()), team2);
	host_bg("begin", id, team1, team2, 0, "");
	npc_event_do(map.bgcallscript.c_str());
}
void host_bg_second() {
	for (const auto& entry : bg_team_db)
		bg_send_xy_timer_sub(entry.second);
	for (int32 i = 0; i < 10; i++) {
		int32 id = host_bg("due", 0, 0, 0, 0, "");
		if (id == 0)
			return;
		host_bg_start(id);
	}
}
// Something that another map or the queue has for a player here.
void host_bg_news(map_session_data* sd, int32 what, int32 a, int32 b, int32 c, const char* text) {
	switch (what) {
		case HOST_BG_LOBBY:
			clif_bg_queue_lobby_notify(text, sd);
			break;
		case HOST_BG_FINISHED:
			clif_bg_queue_apply_result(BG_APPLY_QUEUE_FINISHED, text, sd);
			clif_bg_queue_entry_init(sd);
			break;
		case HOST_BG_NO_WARP:
			clif_messagecolor(sd, color_table[COLOR_LIGHT_GREEN], msg_txt(sd, 337), false, SELF);
			[[fallthrough]];
		case HOST_BG_LATE:
			sc_start(nullptr, sd, SC_ENTRY_QUEUE_APPLY_DELAY, 100, 1, HOST_BG_DELAY);
			clif_bg_queue_entry_init(sd);
			break;
		case HOST_BG_DELAYED:
			clif_messagecolor(sd, color_table[COLOR_LIGHT_GREEN], msg_txt(sd, 340), false, SELF);
			break;
		case HOST_BG_BEGINS:
			clif_bg_queue_entry_init(sd);
			break;
		case HOST_BG_CALLED:
			pc_setpos(sd, a, b >> 16, b & 0xffff, CLR_TELEPORT);
			break;
		case HOST_BG_SAID: {
			std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, a);
			const char* mes = strchr(text, '\n');
			// Everyone here has word of it, and one packet goes to all.
			if (team != nullptr && mes != nullptr && bg_getavailablesd(team.get()) == sd)
				clif_bg_message(team.get(), b, host_bg_line(text, 0).c_str(), mes + 1, strlen(mes + 1));
			break;
		}
		case HOST_BG_INVITED: {
			std::shared_ptr<s_battleground_type> bg = battleground_db.find(a);
			if (bg != nullptr) {
				host_bg_take(bg, sd, b);
				host_bg("joined", a, 0, 0, 0, "");
				host_bg_look();
			}
			break;
		}
	}
}

// Script commands that ask about members on any map.
int32 buildin_bg_team_setxy(struct script_state* st) {
	host_bg("return", script_getnum(st, 2), script_getnum(st, 3), script_getnum(st, 4), 0, "");
	host_bg_look();
	return SCRIPT_CMD_SUCCESS;
}
int32 buildin_bg_getareausers(struct script_state* st) {
	int32 bg_id = script_getnum(st, 2);
	int16 m = map_mapname2mapid(script_getstr(st, 3));
	std::shared_ptr<s_battleground_data> team = util::umap_find(bg_team_db, bg_id);
	if (team == nullptr || m < 0) {
		script_pushint(st, 0);
		return SCRIPT_CMD_SUCCESS;
	}
	for (const auto& member : team->members)
		host_bg("stands", member.sd->id, member.sd->m, member.sd->x, member.sd->y, "");
	int32 from = script_getnum(st, 4) << 16 | script_getnum(st, 5), to = script_getnum(st, 6) << 16 | script_getnum(st, 7);
	script_pushint(st, host_bg("area", bg_id, m, from, to, ""));
	return SCRIPT_CMD_SUCCESS;
}
int32 buildin_bg_get_data(struct script_state* st) {
	int32 bg_id = script_getnum(st, 2), type = script_getnum(st, 3);
	int64 count = host_bg("count", bg_id, 0, 0, 0, "");
	if (type == 1 && count >= 0) {
		for (int32 i = 0; i < count; i++)
			mapreg_setreg(reference_uid(add_str("$@arenamembers"), i), host_bg("member", bg_id, i, 0, 0, ""));
		mapreg_setreg(add_str("$@arenamemberscount"), count);
	} else if (type != 0 && count >= 0)
		ShowError("script:bg_get_data: unknown data identifier %d\n", type);
	script_pushint(st, count > 0 ? count : 0);
	return SCRIPT_CMD_SUCCESS;
}
