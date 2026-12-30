// What the rules expect from headers that are not read.
#define nullpo_ret(t) if (!(t)) return 0;
#define nullpo_retv(t) if (!(t)) return;
#define nullpo_retr(r, t) if (!(t)) return (r);
#define nullpo_retb(t) if (!(t)) break;
#define nullpo_retx(r, t) if (!(t)) return (r);
#define TIMER_FUNC(x) int32 x(int32 tid, t_tick tick, int32 id, intptr_t data)
#define ARR_FIND(__start, __end, __var, __cmp) for ((__var) = (__start); (__var) < (__end); ++(__var)) if (__cmp) break;
#define ARRAYLENGTH(A) (sizeof(A) / sizeof((A)[0]))
#define __FILE__ ""
#define __LINE__ 0
#define __func__ ""
#define __FUNCTION__ ""
#define PRId8 "d"
#define PRId16 "d"
#define PRId32 "d"
#define PRId64 "ld"
#define PRIdPTR "ld"
#define PRIi64 "ld"
#define PRIu8 "u"
#define PRIu16 "u"
#define PRIu32 "u"
#define PRIu64 "lu"
#define PRIuPTR "lu"
#define PRIx32 "x"
#define PRIx64 "lx"
#define PRIX32 "X"
#define PRIX64 "lX"
#define PRIXPTR "lX"
#define PRtf PRId64
#define UINT8_C(x) x
#define UINT16_C(x) x
#define UINT32_C(x) x
#define UINT64_C(x) x
#define INT64_C(x) x
#define UINT8_MAX 255
#define UINT16_MAX 65535
#define UINT32_MAX 4294967295
#define UINT_MAX 4294967295
#define USHRT_MAX 65535
#define UCHAR_MAX 255
#define INT8_MAX 127
#define INT8_MIN (-128)
#define INT16_MAX 32767
#define INT16_MIN (-32768)
#define SHRT_MAX 32767
#define SHRT_MIN (-32768)
#define INT32_MAX 2147483647
#define INT32_MIN (-2147483648)
#define INT_MAX 2147483647
#define INT_MIN (-2147483648)
#define LONG_MAX 9223372036854775807
#define INT64_MAX 9223372036854775807
#define INT64_MIN (-9223372036854775807)
class YamlDatabase { void loadingFinished() {} };
class TypesafeYamlDatabase : public YamlDatabase { std::unordered_map<int64, void*> data; };
class TypesafeCachedYamlDatabase : public TypesafeYamlDatabase {
	std::vector<void*> getCache() {
		std::vector<void*> cache;
		for (auto& it : data)
			cache.push_back(it.second);
		return cache;
	}
};
class FreeBlockLock {};
// One entry of a YAML file, with its name first.
class NodeRef {
	std::string name;
	std::string value;
	bool sequence;
	std::vector<NodeRef> data;
	std::string& key() { return name; }
	std::vector<NodeRef>& children() { return data; }
	std::string& val() { return value; }
	bool is_seq() { return sequence; }
	bool has_children() { return !data.empty(); }
};
