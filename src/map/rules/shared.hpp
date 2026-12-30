// Parts of rAthena's own library that both programs use.
#define NLP_MARK "", 0, ""
// Buffers of the network: what a client sent and what it gets.
std::vector<uint8> packet_in;
std::vector<uint8> packet_out;
#define WFIFOHEAD(fd, size) packet_out.clear()
#define RFIFOP(fd, pos) (wire_at(packet_in, pos))
#define WFIFOP(fd, pos) wire_at(packet_out, pos)
#define RFIFOCP(fd, pos) (wire_at(packet_in, pos))
#define WFIFOCP(fd, pos) wire_at(packet_out, pos)
#define RFIFOB(fd, pos) wire(packet_in, 1)[pos]
#define WFIFOB(fd, pos) wire(packet_out, 1)[pos]
#define RFIFOW(fd, pos) wire(packet_in, 2)[pos]
#define WFIFOW(fd, pos) wire(packet_out, 2)[pos]
#define RFIFOL(fd, pos) wire(packet_in, 4)[pos]
#define WFIFOL(fd, pos) wire(packet_out, 4)[pos]
#define RFIFOQ(fd, pos) wire(packet_in, 8)[pos]
#define WFIFOQ(fd, pos) wire(packet_out, 8)[pos]
#define RFIFOREST(fd) packet_in.size()
#define RFIFOSKIP(fd, len)
#define RBUFP(p, pos) wire_at(p, pos)
#define RBUFCP(p, pos) wire_at(p, pos)
#define RBUFB(p, pos) wire(p, 1)[pos]
#define RBUFW(p, pos) wire(p, 2)[pos]
#define RBUFL(p, pos) wire(p, 4)[pos]
#define RBUFQ(p, pos) wire(p, 8)[pos]
#define WBUFP(p, pos) wire_at(p, pos)
#define WBUFCP(p, pos) wire_at(p, pos)
#define WBUFB(p, pos) wire(p, 1)[pos]
#define WBUFW(p, pos) wire(p, 2)[pos]
#define WBUFL(p, pos) wire(p, 4)[pos]
#define WBUFQ(p, pos) wire(p, 8)[pos]
// Texts that grow.
struct StringBuf { std::string text; };
void StringBuf_Init(StringBuf* self) { self->text = ""; }
void StringBuf_Clear(StringBuf* self) { self->text = ""; }
void StringBuf_Destroy(StringBuf* self) { self->text = ""; }
void StringBuf_Free(StringBuf* self) { }
StringBuf* StringBuf_Malloc() { return new StringBuf(); }
int32 StringBuf_AppendStr(StringBuf* self, const char* text) { self->text += std::string(text); return strlen(text); }
int32 StringBuf_Printf(StringBuf* self, const char* fmt, ...) {
	va_list ap;
	va_start(ap, fmt);
	std::string text;
	int32 count = vsprintf(text, fmt, ap);
	self->text += text;
	va_end(ap);
	return count;
}
const char* StringBuf_Value(StringBuf* self) { return self->text.c_str(); }
int32 StringBuf_Length(StringBuf* self) { return self->text.length(); }
size_t strnlen(const char* text, size_t most) {
	size_t length = strlen(text);
	return length < most ? length : most;
}
// Hands out copies, so the text stays as it was.
char* strtok(char* str, const char* delims) {
	static std::string left;
	if (str != nullptr)
		left = str;
	size_t start = 0;
	while (start < left.length() && strchr(delims, left[start]) != nullptr)
		start++;
	if (start >= left.length()) {
		left = "";
		return nullptr;
	}
	size_t end = start;
	while (end < left.length() && strchr(delims, left[end]) == nullptr)
		end++;
	std::string token = left.substr(start, end - start);
	left = end >= left.length() ? "" : left.substr(end + 1);
	return aStrdup(token.c_str());
}
char* trim(char* str) {
	std::string text = str;
	int32 start = 0;
	int32 end = text.length();
	while (start < end && (text[start] == ' ' || (text[start] >= '\t' && text[start] <= '\r')))
		start++;
	while (end > start && (text[end - 1] == ' ' || (text[end - 1] >= '\t' && text[end - 1] <= '\r')))
		end--;
	strcpy(str, text.substr(start, end - start).c_str());
	return str;
}
char* strcat(char* to, const char* from) {
	std::string text = to;
	text += from;
	strcpy(to, text.c_str());
	return to;
}
void ShowDump(const void* buffer, size_t length) { }
#define TOB(n) ((uint8)((n) & UINT8_MAX))
#define TOW(n) ((uint16)((n) & UINT16_MAX))
#define TOL(n) ((uint32)((n) & UINT32_MAX))
uint32 MakeWord(uint8 a, uint8 b) { return a | (b << 8); }
uint32 MakeDWord(uint16 a, uint16 b) { return a | (b << 16); }
bool safe_substraction(int64 a, int64 b, int64& result) {
	result = a - b;
	return false;
}
bool safe_multiplication(int64 a, int64 b, int64& result) {
	result = a * b;
	return a != 0 && (result / a != b);
}
// Without spaces and the like at both ends, and with single ones inside.
char* normalize_name(char* str, const char* delims) {
	std::string out;
	bool space = false;
	for (int32 i = 0; str[i] != '\0'; i++) {
		if (strchr(delims, str[i]) != nullptr) {
			space = out.length() > 0;
			continue;
		}
		if (space)
			out.push_back(' ');
		space = false;
		out.push_back(str[i]);
	}
	safestrncpy(str, out.c_str(), NAME_LENGTH);
	return str;
}
bool safe_addition(int64 a, int64 b, int64& result) {
	result = a + b;
	return false;
}
int32 strtoint32def(const char* text, int32 other = 0) { return text[0] == '\0' ? other : atoi(text); }
// Clans, as in the original tables.
struct host_clan { int32 id; const char* name; const char* master; const char* map; };
const struct host_clan host_clans[] = {
	{ 1, "Swordman Clan", "Raffam Oranpere", "prontera" },
	{ 2, "Arcwand Clan", "Devon Aire", "geffen" },
	{ 3, "Golden Mace Clan", "Berman Aire", "prontera" },
	{ 4, "Crossbow Clan", "Shaam Rumi", "payon" },
};
// A clan, and one that is with it (0) or against it (1).
const int32 host_clan_ties[][3] = { { 1, 0, 3 }, { 2, 0, 3 }, { 2, 1, 4 }, { 3, 0, 1 }, { 3, 0, 2 }, { 3, 0, 4 }, { 4, 0, 3 }, { 4, 1, 2 } };
void host_make_clan(struct clan* clan, int32 id) {
	const struct host_clan* from = &host_clans[id - 1];
	clan->id = id;
	safestrncpy(clan->name, from->name, NAME_LENGTH);
	safestrncpy(clan->master, from->master, NAME_LENGTH);
	safestrncpy(clan->map, from->map, MAP_NAME_LENGTH_EXT);
	clan->max_member = MAX_CLAN;
	int32 count = 0;
	for (int32 i = 0; i < ARRAYLENGTH(host_clan_ties); i++) {
		if (host_clan_ties[i][0] != id)
			continue;
		clan->alliance[count].opposition = host_clan_ties[i][1];
		clan->alliance[count].clan_id = host_clan_ties[i][2];
		safestrncpy(clan->alliance[count].name, host_clans[host_clan_ties[i][2] - 1].name, NAME_LENGTH);
		count++;
	}
}
// What someone buys from a player's shop on another map, or sells to it. The
// items are what the shop gives, or what it gets.
#define HOST_DEAL_LINES 12
enum { HOST_BACK_AUCTION = 0, HOST_DEAL_BUY = 1, HOST_DEAL_SELL = 2 };
struct host_deal {
	int32 kind, number, char_id, store_char_id, store_id, zeny, count, done;
	char name[NAME_LENGTH];
	int32 index[HOST_DEAL_LINES], amount[HOST_DEAL_LINES];
	uint32 price[HOST_DEAL_LINES];
	struct item items[HOST_DEAL_LINES];
};
