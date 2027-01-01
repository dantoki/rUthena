// What the settings in conf/battle/rustemu.conf do, as far as it does not fit
// into a line of rAthena's rules. rustemu.rs says where these are called.

const t_itemid RUSTEMU_GLISTENING_COAT = 7139;

// Whether this is a Rogue under the Rogue Spirit, when divesting through
// protection is on.
bool rustemu_is_linked_rogue(map_session_data* sd) {
	if (battle_config.divest_through_protection_rate <= 0 || sd == nullptr)
		return false;
	status_change_entry* spirit = sd->sc.getSCE(SC_SPIRIT);
	return spirit != nullptr && spirit->val2 == SL_ROGUE;
}

// Uses up one Glistening Coat; false if there is none.
bool rustemu_use_coat(map_session_data* sd) {
	int16 slot = pc_search_inventory(sd, RUSTEMU_GLISTENING_COAT);
	if (slot < 0)
		return false;
	pc_delitem(sd, slot, 1, 0, 0, LOG_TYPE_CONSUME);
	return true;
}

// Every divest skill for a single place ends here, after rAthena's own try.
// Returns whether the place was divested.
bool rustemu_divest(block_list* src, block_list* target, uint16 skill_id, uint16 skill_lv, bool done) {
	map_session_data* sd = BL_CAST(BL_PC, src);
	if (!rustemu_is_linked_rogue(sd) || !rustemu_use_coat(sd))
		return done;
	clif_emotion(*src, ET_HUK);
	status_change* tsc = status_get_sc(target);
	if (done || tsc == nullptr)
		return done;
	sc_type cover = SC_NONE, strip = SC_NONE;
	switch (skill_id) {
	case RG_STRIPWEAPON: cover = SC_CP_WEAPON; strip = SC_STRIPWEAPON; break;
	case RG_STRIPSHIELD: cover = SC_CP_SHIELD; strip = SC_STRIPSHIELD; break;
	case RG_STRIPARMOR: cover = SC_CP_ARMOR; strip = SC_STRIPARMOR; break;
	case RG_STRIPHELM: cover = SC_CP_HELM; strip = SC_STRIPHELM; break;
	default: return false;
	}
	if (tsc->getSCE(cover) == nullptr || rnd() % 10000 >= battle_config.divest_through_protection_rate)
		return false;
	status_change_end(target, cover);
	sc_start(src, target, strip, 100, skill_lv, skill_get_time(skill_id, skill_lv));
	clif_emotion(*target, ET_BEST);
	return true;
}

void rustemu_say(block_list* to, const char* before, block_list* who, const char* after) {
	map_session_data* sd = BL_CAST(BL_PC, to);
	if (sd == nullptr)
		return;
	char text[CHAT_SIZE_MAX];
	safesnprintf(text, sizeof(text), "%s%s%s", before, status_get_name(*who), after);
	clif_messagecolor(sd, color_table[COLOR_LIGHT_GREEN], text, false, SELF);
}

void rustemu_end_devotion(block_list* guard, block_list* guarded) {
	status_change_end(guarded, SC_DEVOTION);
	rustemu_say(guard, "Devotion on ", guarded, " ended: out of range.");
	rustemu_say(guarded, "Devotion from ", guard, " ended: out of range.");
}

// After each step of somebody who protects others or is protected.
void rustemu_devotion_step(map_session_data* sd) {
	if (!battle_config.devotion_ends_out_of_range)
		return;
	for (int32 i = 0; i < MAX_DEVOTION; i++) {
		if (sd->devotion[i] == 0)
			continue;
		map_session_data* guarded = map_id2sd(sd->devotion[i]);
		if (guarded == nullptr)
			continue;
		status_change_entry* devotion = guarded->sc.getSCE(SC_DEVOTION);
		if (devotion != nullptr && !check_distance_bl(sd, guarded, devotion->val3))
			rustemu_end_devotion(sd, guarded);
	}
	status_change_entry* devotion = sd->sc.getSCE(SC_DEVOTION);
	if (devotion == nullptr)
		return;
	block_list* guard = map_id2bl(devotion->val1);
	if (guard != nullptr && !check_distance_bl(guard, sd, devotion->val3))
		rustemu_end_devotion(guard, sd);
}

// Tells the caster why Devotion does not start. Always true.
bool rustemu_too_far(block_list* src, block_list* target, uint16 skill_id) {
	if (skill_id == CR_DEVOTION && battle_config.devotion_ends_out_of_range)
		rustemu_say(src, "", target, " is out of range for Devotion.");
	return true;
}
