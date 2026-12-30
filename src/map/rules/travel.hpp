// Monsters that go to another map. rAthena changes the number of their map;
// here the other map gets all that is known of them and makes them anew.
struct host_traveller {
	status_data status, base_status;
	view_data vd;
	bool based, dressed, can_summon, immune_attack, blockedmove, blockedskill;
	int32 size, ai, copy_master_mode, npc_killmonster, provoke_flag, rebirth;
	int32 master_id, bg_id, dir;
	int64 deleted_in;
	char title[NAME_LENGTH], idle_event[EVENT_NAME_LENGTH];
	std::vector<int64> effects;
};
void host_pack_traveller(mob_data* md, struct host_traveller* to) {
	memcpy(&to->status, &md->status, sizeof(struct status_data));
	to->based = md->base_status != nullptr;
	if (to->based)
		memcpy(&to->base_status, md->base_status, sizeof(struct status_data));
	to->dressed = md->vd_changed;
	if (to->dressed)
		memcpy(&to->vd, md->vd, sizeof(struct view_data));
	to->size = md->special_state.size;
	to->ai = md->special_state.ai;
	to->copy_master_mode = md->state.copy_master_mode;
	to->npc_killmonster = md->state.npc_killmonster;
	to->provoke_flag = md->state.provoke_flag;
	to->rebirth = md->state.rebirth;
	to->can_summon = md->can_summon;
	to->master_id = md->master_id;
	to->bg_id = md->bg_id;
	to->dir = md->ud.dir;
	to->immune_attack = md->ud.immune_attack;
	to->blockedmove = md->ud.state.blockedmove;
	to->blockedskill = md->ud.state.blockedskill;
	safestrncpy(to->title, md->ud.title, NAME_LENGTH);
	safestrncpy(to->idle_event, md->idle_event, EVENT_NAME_LENGTH);
	if (md->deletetimer != INVALID_TIMER) {
		const struct TimerData* timer = get_timer(md->deletetimer);
		if (timer != nullptr)
			to->deleted_in = max(timer->tick - gettick(), 1);
	}
	for (const auto& [type, sce] : md->sc.data) {
		t_tick left = INFINITE_TICK;
		if (sce.timer != INVALID_TIMER) {
			const struct TimerData* timer = get_timer(sce.timer);
			if (timer == nullptr || timer->func != status_change_timer)
				continue;
			left = timer->tick > gettick() ? timer->tick - gettick() : 0;
		}
		to->effects.push_back(type);
		to->effects.push_back(left);
		to->effects.push_back(sce.val1);
		to->effects.push_back(sce.val2);
		to->effects.push_back(sce.val3);
		to->effects.push_back(sce.val4);
	}
}
void host_unpack_traveller(mob_data* md, struct host_traveller* from) {
	md->special_state.size = from->size;
	md->special_state.ai = (enum mob_ai)from->ai;
	md->state.copy_master_mode = from->copy_master_mode;
	md->state.npc_killmonster = from->npc_killmonster;
	md->state.provoke_flag = from->provoke_flag;
	md->state.rebirth = from->rebirth;
	md->can_summon = from->can_summon;
	// One whose master stays behind would die at once here.
	md->master_id = map_id2bl(from->master_id) != nullptr ? from->master_id : 0;
	md->bg_id = from->bg_id;
	md->ud.dir = from->dir;
	md->ud.immune_attack = from->immune_attack;
	md->ud.state.blockedmove = from->blockedmove;
	md->ud.state.blockedskill = from->blockedskill;
	safestrncpy(md->ud.title, from->title, NAME_LENGTH);
	safestrncpy(md->idle_event, from->idle_event, EVENT_NAME_LENGTH);
	if (from->based) {
		if (md->base_status == nullptr)
			md->base_status = (struct status_data*)aCalloc(1, sizeof(struct status_data));
		memcpy(md->base_status, &from->base_status, sizeof(struct status_data));
	}
	if (from->dressed) {
		mob_set_dynamic_viewdata(md);
		memcpy(md->vd, &from->vd, sizeof(struct view_data));
	}
	for (int32 i = 0; i + 5 < from->effects.size(); i += 6)
		status_change_start(nullptr, md, (sc_type)from->effects[i], 10000, from->effects[i + 2], from->effects[i + 3],
			from->effects[i + 4], from->effects[i + 5], from->effects[i + 1],
			SCSTART_NOAVOID | SCSTART_NOTICKDEF | SCSTART_LOADED | SCSTART_NORATEDEF);
	memcpy(&md->status, &from->status, sizeof(struct status_data));
	if (from->deleted_in > 0)
		md->deletetimer = add_timer(gettick() + from->deleted_in, mob_timer_delete, md->id, 0);
}
bool host_is_clone(mob_data* md) { return mob_is_clone(md->mob_id); }
int32 mob_warpslave_sub(block_list* bl, va_list ap);
int32 original_unit_warp(block_list* bl, int16 m, int16 x, int16 y, clr_type type);
int32 unit_warp(block_list* bl, int16 m, int16 x, int16 y, clr_type type) {
	if (bl == nullptr || m < 0 || m == bl->m || bl->type == BL_PC)
		return original_unit_warp(bl, m, x, y, type);
	// The rest belongs to a player, who has to come along, or is an NPC.
	if (bl->type != BL_MOB || bl->prev == nullptr || type == CLR_DEAD)
		return 1;
	mob_data* md = reinterpret_cast<mob_data*>(bl);
	// Those of castles stay in them, and only this map knows a clone.
	if (md->guardian_data != nullptr || mob_is_clone(md->mob_id))
		return 1;
	if (map_getmapflag(bl->m, MF_MONSTER_NOTELEPORT) && md->master_id == 0)
		return 1;
	if (map_getmapflag(m, MF_NOBRANCH) && battle_config.mob_warp & 4 && md->master_id == 0)
		return 1;
	if (x < 0 || y < 0) {
		if (!map_search_freecell(nullptr, m, &x, &y, -1, -1, 1))
			return 2;
	} else if (map_getcell(m, x, y, CELL_CHKNOREACH)) {
		ShowWarning("unit_warp: Specified non-walkable target cell: %d at [%d,%d]\n", m, x, y);
		if (!map_search_freecell(nullptr, m, &x, &y, 4, 4, 1))
			return 2;
	}
	int32 slaves = battle_config.slave_stick_with_master ? 0 : mob_countslave(bl);
	int32 from = bl->m;
	if (!unit_remove_map(bl, type))
		return 3;
	skill_clear_unitgroup(bl);
	if (host_ask("send monster", bl->id, m, (std::to_string(x) + " " + std::to_string(y)).c_str()) == 0)
		return 4;
	bl->m = m;
	bl->x = x;
	bl->y = y;
	if (slaves > 0)
		map_foreachinmap(mob_warpslave_sub, from, BL_MOB, bl, MOB_SLAVEDISTANCE);
	return 0;
}
