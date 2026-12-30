use crate::*;

#[derive(Default)]
struct World {
    state: State,
    log: Vec<i64>,
    hp: i64,
}

const NATIVES: [&str; 6] = ["note", "each_unit", "swap_out", "unit::twice", "keep", "send"];
const HOSTED: [&str; 1] = ["unit.hp"];

impl Host for World {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }
    fn call(&mut self, program: &Program, function: usize, args: &mut [Value]) -> Result<Value> {
        match NATIVES[function] {
            "note" => {
                for arg in args.iter() {
                    self.log.push(arg.int()?);
                }
                Ok(Value::Int(1))
            }
            "each_unit" => {
                let mut sum = 0;
                for unit in program.global(self, "units").and_then(|u| program.entries(self, u))? {
                    let mut list = vec![unit];
                    list.extend_from_slice(&args[1..]);
                    sum += program.call_value(self, args[0], &mut list)?.int()?;
                }
                Ok(Value::Int(sum))
            }
            "unit::twice" => {
                let id = program.get(self, args[0], program.name("id").unwrap())?;
                Ok(Value::Int(id.int()? * 2))
            }
            "keep" => Ok(Value::Null),
            "send" => {
                let bytes = program.bytes(self, args[0], args[1].int()? as usize)?;
                self.log.extend(bytes.into_iter().map(i64::from));
                Ok(Value::Null)
            }
            _ => {
                args[0] = Value::Int(77);
                Ok(Value::Null)
            }
        }
    }
    fn read(&mut self, _: &Program, _: Obj, _: usize) -> Result<Value> {
        Ok(Value::Int(self.hp))
    }
    fn write(&mut self, _: &Program, _: Obj, _: usize, value: Value) -> Result<()> {
        self.hp = value.int()?;
        Ok(())
    }
}

const TYPES: &str = "
struct point { int16 x, y; };
struct unit { int32 id; int32 hp; uint8 small; unsigned flag : 2; point at; point path[3]; int32 list[2][2];
    std::vector<point> all; std::unordered_map<int32, point> known; unit* next; char name[24]; int32 last; };
struct Damage { int64 left, right; int32 flag; point at; };
unit units[4];
";

fn program(text: &str) -> Program {
    let options = Options { natives: &NATIVES, hosted: &HOSTED, defines: &[("RENEWAL", 1)] };
    let files = [("types.hpp".into(), TYPES.into()), ("test.cpp".into(), text.into())];
    let program = Program::build(&files, &options, World::default(), |_, _| Ok(())).unwrap();
    assert_eq!(program.skipped().map(|s| s.1.to_string()).collect::<Vec<_>>(), Vec::<String>::new());
    program
}

fn run(body: &str) -> Result<i64> {
    let program = program(&format!("int32 f(int32 a) {{ {body} }}"));
    let mut world = World { state: program.state(), hp: 50, ..World::default() };
    program.call(&mut world, "f", &mut [Value::Int(7)])?.int()
}

#[test]
fn numbers_work_like_in_c() {
    assert_eq!(run("return a / 2 * 2 + a % 4;").unwrap(), 9);
    assert_eq!(run("return -a / 2;").unwrap(), -3);
    assert_eq!(run("uint8 x = 300; return x;").unwrap(), 44);
    assert_eq!(run("int16 x = 40000; return x;").unwrap(), 40000 - 65536);
    assert_eq!(run("double d = 1.5; d += a; return (int32)(d * 2);").unwrap(), 17);
    assert_eq!(run("return 1 | 2 ^ 3 & 1 << 2;").unwrap(), 3);
    assert_eq!(run("return a > 5 && a < 10 ? 0x10 : ~0;").unwrap(), 16);
    assert_eq!(run("return cap(a);").unwrap_err().to_string(), "unknown function cap, in f (test.cpp:1)");
    assert!(run("return a / 0;").unwrap_err().to_string().starts_with("division by zero"));
    assert!(run("while (true) {} return 0;").unwrap_err().to_string().starts_with("took too long"));
}

#[test]
fn statements_work_like_in_c() {
    assert_eq!(
        run("int32 s = 0; for (int32 i = 0; i < 5; i++) { if (i == 3) continue; s += i; } return s;").unwrap(),
        7
    );
    assert_eq!(run("int32 s = 0; do { s++; } while (s < a); return s;").unwrap(), 7);
    let switch = "switch (a) { case 1: return 1; case 7: a++; [[x]] case 8: a *= 2; break; default: a = 0; } return a;";
    assert_eq!(run(&switch.replace("[[x]]", "")).unwrap(), 16);
    assert_eq!(run("int32 x[] = { 3, 4, 5 }; x[1] += a; return x[1] + sizeof(x) / sizeof(x[0]);").unwrap(), 14);
    assert_eq!(run("int32 g[2][2] = { {1,2}, {3,4} }; g[0][1] = 9; return g[0][1] + g[1][1];").unwrap(), 13);
    assert_eq!(
        run("struct Damage d = {}; d.left = 4; Damage e = d; e.left++; return d.left * 10 + e.left;").unwrap(),
        45
    );
    assert_eq!(run("if (int32 b = a - 7; b == 0) return 5; else return 6;").unwrap(), 5);
    assert_eq!(
        run("std::vector<int32> v; v.push_back(4); int32 s = 0; for (const auto& x : v) s += x; return s;").unwrap(),
        4
    );
}

#[test]
fn macros_and_conditions() {
    let text = r#"
#define DOUBLE(x) ((x) + (x)) /* twice */
#define LONG(v) \
    v = v * 100; \
    v++
#if defined(RENEWAL) && 20250716 >= 20170830
enum e_thing : int32 { A = 5, B, C = A | 8, };
#else
enum e_thing { A = 1 };
#endif
int32 f(int32 a) {
#ifndef RENEWAL
    return 0;
#elif 1 > 2
    return 1;
#else
    int32 v = DOUBLE(a + 1); // = 16
    LONG(v);
    return v + B + C;
#endif
}
"#;
    let program = program(text);
    assert_eq!(
        program.call(&mut World { state: program.state(), ..World::default() }, "f", &mut [Value::Int(7)]).unwrap(),
        Value::Int(1601 + 6 + 13)
    );
    assert_eq!(program.constant("C"), Some(13));
}

#[test]
fn skills_are_classes() {
    let text = r#"
enum e_skill { SM_BASH = 5, SM_ENDURE = 8 };
class SkillImpl {
public:
    explicit SkillImpl(e_skill skill_id);
    virtual ~SkillImpl() = default;
    e_skill getSkillId() const;
    virtual void ratio(int32 lv, int32& ratio) const;
protected:
    e_skill skill_id_;
};
SkillImpl::SkillImpl(e_skill skill_id){ this->skill_id_ = skill_id; }
e_skill SkillImpl::getSkillId() const { return skill_id_; }
void SkillImpl::ratio(int32 lv, int32& ratio) const { ratio += 1; }
class StatusSkill : public SkillImpl { bool end; public: StatusSkill(e_skill id, bool end = true); void go(int32 x) const; };
StatusSkill::StatusSkill(e_skill id, bool end) : SkillImpl(id) { this->end = end; }
void StatusSkill::go(int32 x) const { note(getSkillId(), this->end, x); }
class SkillBash : public StatusSkill { public: SkillBash(); void ratio(int32 lv, int32& ratio) const override; };
SkillBash::SkillBash() : StatusSkill(SM_BASH, false) {}
void SkillBash::ratio(int32 lv, int32& ratio) const { SkillImpl::ratio(lv, ratio); ratio += 30 * lv; }
std::unique_ptr<const SkillImpl> Factory::create(const e_skill skill_id) const {
    switch( skill_id ) {
        case SM_BASH: return std::make_unique<SkillBash>();
        case SM_ENDURE: return std::make_unique<StatusSkill>(skill_id);
        default: return nullptr;
    }
}
"#;
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    let mut args = [Value::Int(3), Value::Int(100)];
    program.skill(&mut world, 5, "ratio", &mut args).unwrap().unwrap();
    assert_eq!(args[1], Value::Int(191));
    program.skill(&mut world, 5, "go", &mut [Value::Int(1)]).unwrap().unwrap();
    program.skill(&mut world, 8, "go", &mut [Value::Int(2)]).unwrap().unwrap();
    assert_eq!(world.log, [5, 0, 1, 8, 1, 2]);
    assert!(program.skill(&mut world, 9, "go", &mut []).is_none());
}

#[test]
fn the_host_can_call_back() {
    let text = r#"
int32 counter[4];
int32 each_unit(int32 (*func)(unit*, va_list), ...);
void other(int32 x, bool more = true, int32 last = 9);
int32 each(unit* bl, va_list ap) {
    int32 add = va_arg(ap, int32);
    unit* src = va_arg(ap, unit*);
    int32* sum = va_arg(ap, int32*);
    if (src == bl) return 0;
    counter[1]++;
    (*sum) += 2;
    bl->hp -= add;
    return 1;
}
int32 f(int32 a) {
    int32 changed = 0, sum = 1;
    unit* src = &units[2];
    src->id = 21;
    swap_out(&changed);
    int32 hit = each_unit(each, 5, src, &sum);
    return hit * 10000 + counter[1] * 1000 + changed * 10 + sum + src->twice();
}
"#;
    let program = program(text);
    let mut world = World { state: program.state(), hp: 50, ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(1)]).unwrap(), Value::Int(33770 + 7 + 42));
    assert_eq!(world.hp, 35);
    // Counters stay between calls.
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(1)]).unwrap(), Value::Int(36770 + 7 + 42));
    let gaps = program.gaps("f");
    assert!(gaps.is_empty(), "{gaps:?}");
}

#[test]
fn structs_follow_their_declaration() {
    assert_eq!(
        run("unit u; u.small = 300; u.flag = 7; u.at.x = 40000; return u.small + u.flag + (u.at.x < 0);").unwrap(),
        48
    );
    assert_eq!(
        run("unit u; u.path[1].y = 3; u.list[1][0] = 4; return u.path[1].y + u.list[1][0] + u.path[2].x;").unwrap(),
        7
    );
    assert_eq!(
        run("unit u; return u.list[2][0];").unwrap_err().to_string(),
        "place 2 in a list of 2, in f (test.cpp:1)"
    );
    assert_eq!(run("unit u; unit v; v.at.x = 5; u.at = v.at; v.at.x = 6; return u.at.x;").unwrap(), 5);
    assert_eq!(run("unit u; unit* p = &u; p->next = p; p->next->at.x = 5; return u.at.x;").unwrap(), 5);
    assert_eq!(run("unit u; return u.next->id;").unwrap_err().to_string(), "id of nothing, in f (test.cpp:1)");
    assert_eq!(
        run("unit u; u.id = 3; u.at.y = 4; u.last = 5; memset(&u.at, 0, sizeof(u.at)); return u.id + u.at.y + u.last;")
            .unwrap(),
        8
    );
    assert_eq!(run("unit u; u.id = 3; u.at.y = 4; u.last = 5; memset(&u.small, 0, sizeof(u) - sizeof(u.id)); return u.id + u.at.y + u.last;").unwrap(), 3);
    assert_eq!(
        run("unit u; int32* p = &u.last; *p = 5; (*p)++; int32 x = 2; int32* q = &x; *q += *p; return x;").unwrap(),
        8
    );
    assert_eq!(
        run("unit u; u.id = 3; u.at.y = 4; u.last = 5; u.id = {}; u.at = {}; return u.id + u.at.y + u.last;").unwrap(),
        5
    );
    assert_eq!(run("point p; p.x = 4; p = {}; p.y = 2; return p.x * 10 + p.y;").unwrap(), 2);
    assert_eq!(run("int32 l[4] = { 1, 2, 3, 4 }; int32 i = 1; memmove(l+i, l+i+1, (3-i)*sizeof(int32)); return l[0] * 1000 + l[1] * 100 + l[2] * 10 + l[3];").unwrap(), 1344);
    assert_eq!(run("static int32 n = 3; n++; return n;").unwrap(), 4);
}

#[test]
fn containers_and_lambdas() {
    assert_eq!(run("unit u; u.all.push_back({ 3, 4 }); point p = u.all[0]; p.x = 9; for (auto& it : u.all) it.x++; return u.all[0].x * 10 + p.x;").unwrap(), 49);
    assert_eq!(run("unit u; u.known[5].x = 2; u.known[6].x = 3; int32 s = 0; for (const auto& [id, at] : u.known) s += id * at.x; return s;").unwrap(), 28);
    assert_eq!(run("unit u; u.known[5].x = 2; auto it = u.known.find(5); if (it == u.known.end()) return 0; it->second.x = 8; u.known.erase(it); return u.known.size() * 10 + (util::umap_find(u.known, 5) == nullptr);").unwrap(), 1);
    assert_eq!(run("std::vector<int32> v = { 4, 8, 6 }; auto it = std::find_if(v.begin(), v.end(), [&](int32 x) { return x > a; }); return *it;").unwrap(), 8);
    assert_eq!(run("std::vector<int32> v = { 4, 8, 6 }; std::sort(v.begin(), v.end(), [](int32 x, int32 y) { return x > y; }); return v[0] * 100 + v[1] * 10 + v[2];").unwrap(), 864);
    assert_eq!(
        run("std::bitset<8> b; b.set(3); b.set(1); b.reset(1); return b[3] * 10 + b.count() + b.any();").unwrap(),
        12
    );
    assert_eq!(
        run("unit* u = (unit*)aCalloc(2, sizeof(unit)); u[1].id = 4; u->id = 5; return u[0].id * 10 + u[1].id;")
            .unwrap(),
        54
    );
    assert_eq!(run("std::string s = \"SC_\"; s = s + \"Stun\"; char n[24]; safesnprintf(n, sizeof(n), \"%s-%03d\", s.c_str(), a); return s == \"SC_Stun\" && strcmp(n, \"SC_Stun-007\") == 0;").unwrap(), 1);
}

#[test]
fn numbers_behind_pointers() {
    let text = "void add(int32* x, uint32* y) { if (x) *x += 5; if (y) { *y = *y * 2; y = nullptr; } }
        void on(int32* x) { add(x, nullptr); }
        int32 f(int32 a) { int32 x = 0; uint32 y = 3; unit u; u.last = 0; add(&x, &y); on(&u.last); on(&x); return x * 100 + y * 10 + u.last; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(1)]).unwrap(), Value::Int(1065));
}

#[test]
fn what_nobody_holds_is_freed() {
    let program = program(
        "unit* f(int32 a) { unit* u = new unit(); u->at.x = 3; units[1].next = u; return u; } void g() { units[1].next = nullptr; }",
    );
    let mut world = World { state: program.state(), ..World::default() };
    let made = program.call(&mut world, "f", &mut [Value::Int(1)]).unwrap().obj().unwrap();
    world.state.collect(std::iter::empty());
    assert!(world.state.store.node(made).is_some());
    program.call(&mut world, "g", &mut []).unwrap();
    world.state.collect(std::iter::once(Value::Obj(made)));
    assert!(world.state.store.node(made).is_some());
    world.state.collect(std::iter::empty());
    assert!(world.state.store.node(made).is_none());
}

const PACKETS: &str = "
#define WBUFW(p, pos) wire(p, 2)[pos]
#define WBUFL(p, pos) wire(p, 4)[pos]
#define WBUFP(p, pos) wire_at(p, pos)
struct SUB { uint16 id; char name[4]; };
struct PACKET { int16 type; int16 length; char title[8]; uint32 at[2]; uint8 pos[3]; SUB list[]; };
static uint8 packet_buffer[65535];
std::vector<uint8> input;
void place(uint8* p, uint16 pos, int32 x) { p += pos; p[0] = x >> 8; p[1] = (uint8)x; }
void make() {
    PACKET* p = reinterpret_cast<PACKET*>(packet_buffer);
    p->type = 0x1234;
    p->length = sizeof(*p);
    safestrncpy(p->title, \"longer than it\", sizeof(p->title));
    p->at[1] = -2;
    place(&p->pos[0], 1, 0x506);
    for (int32 i = 0; i < 2; i++) { SUB& sub = p->list[i]; sub.id = i + 1; sub.name[0] = 'a' + i; p->length += static_cast<decltype(p->length)>(sizeof(p->list[0])); }
    send(p, p->length);
}
struct LETTER { int16 length; int8 count; char text[]; };
struct GOODS { uint16 id; uint8 count; uint16 costs[1]; };
struct COST { uint16 id; };
void letter() {
    LETTER* p = reinterpret_cast<LETTER*>(packet_buffer);
    p->length = sizeof(*p);
    safestrncpy((char*)WBUFP(p, p->length), \"hey\", 4);
    p->length += 4;
    p->count = 0;
    for (int32 i = 0; i < 2; i++) {
        GOODS* goods = reinterpret_cast<GOODS*>(WBUFP(p, p->length));
        goods->id = 7 + i;
        p->length += sizeof(*goods) - sizeof(goods->costs);
        p->count++;
        for (int32 j = 0; j < 2; j++) {
            COST* cost = reinterpret_cast<COST*>(WBUFP(p, p->length));
            cost->id = 0x100 + j;
            p->length += sizeof(*cost);
            goods->count++;
        }
    }
    send(p, p->length);
}
int32 read() {
    uint8 buf[16];
    WBUFW(buf, 0) = 0x0201;
    WBUFL(buf, 2) = -1;
    safestrncpy((char*)&buf[6], \"hey\", 6);
    char name[6];
    safestrncpy(name, (char*)&buf[7], sizeof(name));
    const SUB* sub = (SUB*)&input[1];
    return (WBUFW(buf, 0) == 0x0201) + 2 * (WBUFL(buf, 2) == 0xffffffff) + 4 * (strcmp(name, \"ey\") == 0)
        + 8 * (sub->id == 0x0302) + 16 * (strcmp(sub->name, \"A\") == 0) + 32 * (sizeof(SUB) == 6) + 64 * (sizeof(buf) == 16);
}
";

#[test]
fn packets_have_the_bytes_of_c() {
    let program = program(PACKETS);
    let mut world = World { state: program.state(), ..World::default() };
    let input = program.global(&mut world, "input").unwrap().obj().unwrap();
    program.write_buffer(&mut world, input, 0, &[1, 2, 3, 65, 0, 66, 67]).unwrap();
    assert_eq!(program.call(&mut world, "read", &mut []).unwrap().int().unwrap(), 127);
    program.call(&mut world, "make", &mut []).unwrap();
    let mut wanted = vec![0x34, 0x12, 35, 0];
    wanted.extend(b"longer \0\0\0\0\0".map(i64::from));
    wanted.extend([0xfe, 0xff, 0xff, 0xff, 0, 5, 6, 1, 0, 97, 0, 0, 0, 2, 0, 98, 0, 0, 0]);
    assert_eq!(world.log, wanted);
    world.log.clear();
    program.call(&mut world, "letter", &mut []).unwrap();
    assert_eq!(world.log, [21, 0, 2, 104, 101, 121, 0, 7, 0, 2, 0, 1, 1, 1, 8, 0, 2, 0, 1, 1, 1]);
}

const TABLE: &str = "
enum { MOST = 0xCF, PLACES = 20 };
struct s_entry { int16 len; void (*func)(int32, int32); int16 pos[PLACES]; };
struct s_entry entries[MOST + 1];
int32 seen;
void handle(int32 fd, int32 x) { seen = fd + x; }
void add(uint16 cmd, uint16 length, void (*func)(int32, int32), ...) {
    va_list argp;
    int32 i;
    entries[cmd].len = length;
    entries[cmd].func = func;
    va_start(argp, func);
    for (i = 0; i < PLACES; i++) {
        int32 offset = va_arg(argp, int32);
        if (offset == 0)
            break;
        entries[cmd].pos[i] = offset;
    }
    va_end(argp);
}
int32 fill() {
    memset(entries, 0, sizeof(entries));
    add(5, 10, handle, 2, 4, 0);
    add(6, 10, nullptr, 0);
    entries[5].func(1, 2);
    return seen * 100 + entries[5].pos[1] * 10 + (entries[6].func == nullptr) + (entries[7].func == nullptr);
}
";

#[test]
fn tables_can_hold_functions() {
    let program = program(TABLE);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "fill", &mut []).unwrap().int().unwrap(), 342);
}

#[test]
fn destructors_run_when_an_entry_goes() {
    let text = "struct entry { int32 n; entry(); ~entry(); }; entry::entry() { this->n = 1; } entry::~entry() { note(this->n); }
        struct owner { std::unordered_map<int32, entry> all; std::vector<std::shared_ptr<entry>> list; };
        int32 f(int32 a) { owner o; o.all[3].n = 4; o.all[5].n = 6; o.list.push_back(std::make_shared<entry>());
            int32 gone = o.all.erase(3) + o.all.erase(9) * 10; o.all.clear(); o.list.clear(); return gone; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(1));
    assert_eq!(world.log, [4, 6, 1]);
}

#[test]
fn bytes_through_a_pointer() {
    let text = "struct S { int16 type; uint8 move[6]; };
        static inline void POS(uint8* p, uint16 pos, int16 x0) { p += pos; p[0] = (uint8)(x0>>2); p[1] = (uint8)((x0<<6) | 1); }
        int32 f(int32 a) { S s{}; POS(s.move, 0, a); POS(s.move, 3, a); return s.move[0] * 1000 + s.move[1] + s.move[4]; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(2130));
}

#[test]
fn texts_know_when_nothing_is_found() {
    let text = "typedef struct pair_of { int32 (*func)(struct state *st); const char *name; } pair_of;
        typedef enum kind_of { K_ONE = 4, K_TWO } kind_of;
        int32 f(int32 a) { std::string time = \"5+2\"; int32 n = K_TWO; pair_of p{}; p.name = \"x\";
            if (time.find(\"+\") != std::string::npos) n += 10;
            if (time.find( \"-\" ) == std::string::npos) n += 100;
            return n; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(115));
}

#[test]
fn pointers_into_a_text() {
    let text = "static int32 split(char* p, int32* day) { int32 n = 0;
            while (p[0] != '\\0') { int32 value = atoi(p);
                if (p[0] == '-' || p[0] == '+') p++;
                while (p[0] >= '0' && p[0] <= '9') p++;
                if (strncasecmp(p, \"MONDAY\", 6) == 0) { *day = 1; p = p + 6; }
                else if (*p == 'h') { n += value * 60; p += 1; }
                else if (p[0] == 'm' && p[1] == 'n') { n += value; p += 2; }
                else p++; }
            return n; }
        int32 f(int32 a) { std::string t = \"MONDAY+2h 5mn\"; int32 day = 0; t += 'x'; t = t + '\\t';
            return split(const_cast<char *>(t.c_str()), &day) + day * 1000 + t.length() * 10000; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(151125));
}

#[test]
fn compares_bytes_and_finds_texts() {
    let text = "struct item { int16 id; uint32 card[4]; };
        int32 f(int32 a) { item x{}, y{}; x.card[2] = 5; int32 n = memcmp(x.card, y.card, sizeof(x.card)) != 0 ? 1 : 0;
            y.card[2] = 5; y.id = 3; if (memcmp(&x.card, &y.card, sizeof(x.card)) == 0) n += 10; if (memcmp(&x, &y, sizeof(item))) n += 100;
            const char* p = strstr(\"one::two\", \"::\"); if (p != nullptr && strcmp(p + 2, \"two\") == 0) n += 1000;
            if (strstr(\"one\", \"x\") == nullptr && strchr(\"one\", 'x') == nullptr) n += 10000;
            if (*strchr(\"one\", 'n') != 'n') n = 0; return n; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(11111));
}

#[test]
fn structs_survive_as_text() {
    let text = "struct item { int32 id; uint32 card[4]; }; struct bag { char name[24]; int32 zeny; item items[3]; item* best;
            std::unordered_map<int32, item> more; std::vector<item> list; std::unordered_map<std::string, int32> named; };
        bag old, fresh;
        int32 f(int32 a) { strcpy(old.name, \"Poring\"); old.zeny = a; old.items[1].card[2] = 7; old.best = &old.items[1];
            old.more[5].id = 6; item i{}; i.id = 8; old.list.push_back(i); old.named[\"x\"] = 0; old.named[\"y\"] = 3; return 0; }
        int32 g(int32 a) { return fresh.zeny + fresh.items[1].card[2] * 100 + fresh.more[5].id * 1000 + fresh.list[0].id * 10000
            + (fresh.best == nullptr ? 100000 : 0) + strlen(fresh.name) * 1000000 + (fresh.named.size() * 10 + fresh.named[\"y\"]) * 10000000; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap();
    let [old, fresh] = ["old", "fresh"].map(|n| program.global(&mut world, n).unwrap().obj().unwrap());
    let mut frozen = program.freeze(&mut world, old);
    // A field that is gone after an update.
    frozen["gone"] = 5.into();
    assert!(frozen.get("best").is_none());
    program.thaw(&mut world, fresh, &frozen).unwrap();
    assert_eq!(program.call(&mut world, "g", &mut [Value::Int(9)]).unwrap(), Value::Int(236_186_709));
}

#[test]
fn a_variable_named_like_its_struct() {
    let text = "struct clan { int32 id; char name[24]; int16 n; };
        struct host_clan { int32 id; const char* name; };
        const struct host_clan clans[] = { { 1, \"ab\" }, { 2, \"cd\" }, };
        static std::unordered_map<int32, std::shared_ptr<struct clan>> clan_db;
        int32 f(int32 a) { for (int32 i = 0; i < 2; i++) {
            std::shared_ptr<struct clan> clan = std::make_shared<struct clan>();
            clan->id = clans[i].id; safestrncpy(clan->name, clans[i].name, 24); clan->n = clans[i].name[0];
            clan_db[clan->id] = clan; }
            return clan_db[2]->n + clan_db[1]->name[1]; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(99 + 98));
}

#[test]
fn bit_fields_share_bytes() {
    let text = "struct flags { int16 id; uint8 known : 1; uint8 broken : 1; uint8 rest : 6; int8 last; };
        int32 f(int32 a) { flags one{}; one.id = 5; one.broken = 1; one.rest = 3; one.last = 9; send(&one, sizeof(one));
            uint8 buf[16]; memcpy(&buf[2], &one, sizeof(one)); flags* two = (flags*)&buf[2];
            return two->known + two->broken * 10 + two->rest * 100 + two->last * 1000; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(9310));
    assert_eq!(world.log, [5, 0, 0b1110, 9]);
}

#[test]
fn buffers_have_numbers_at_any_place() {
    let text = "int32 g(const uint8* data) { return *(uint16*)(data + 4*0 + 1) + *(int32*)(data + 3); }
        int32 f(int32 a) { uint8 buf[8]; memset(buf, 0, 8); buf[1] = 1; buf[2] = 1; buf[3] = 0xfe;
            buf[4] = 0xff; buf[5] = 0xff; buf[6] = 0xff; *(uint16*)(buf + 6) = 0xffff; return g(buf); }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(257 - 2));
}

#[test]
fn files_have_private_names() {
    let options = Options { natives: &NATIVES, hosted: &HOSTED, defines: &[] };
    let files = [
        ("a.cpp".into(), "static const int32 table[] = { 1, 2 }; static int32 get() { return table[1]; } int32 a() { return get(); }".into()),
        ("b.cpp".into(), "static const int32 table[] = { 3, 4 }; static int32 get() { return table[1]; } int32 b() { return get(); }".into()),
    ];
    let program = Program::build(&files, &options, World::default(), |_, _| Ok(())).unwrap();
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "a", &mut []).unwrap(), Value::Int(2));
    assert_eq!(program.call(&mut world, "b", &mut []).unwrap(), Value::Int(4));
}

#[test]
fn texts_are_formatted_like_in_c() {
    let is = |given: &str, wanted: &str| {
        let code = format!("char text[64]; snprintf(text, 64, {given}); return std::string(text) == \"{wanted}\";");
        assert_eq!(run(&code).unwrap(), 1, "{given}");
    };
    is("\"%0*u#%0*u\", 4, 12, 6, 7", "0012#000007");
    is("\"%-5d|%5d|%05d\", 1, 2, 3", "1    |    2|00003");
    is("\"%.2s %.*s %d\", \"abc\", 1, \"xyz\", 5", "ab x 5");
    is("\"%.2f\", 1.5", "1.50");
}

#[test]
fn texts_and_lists_change_inside() {
    assert_eq!(run("std::string s = \"Player\"; s.replace(3, 3, 3, '*'); return s == \"Pla***\";").unwrap(), 1);
    assert_eq!(
        run("std::vector<int32> v; v.push_back(1); v.push_back(2); v.pop_front(); return v[0] * 10 + v.size();")
            .unwrap(),
        21
    );
}

#[test]
fn a_buffer_can_be_a_list_of_structs() {
    let text = "struct part { int16 a; int32 b; }; int32 f(int32 a) { part all[40] = {};
        for (int32 i = 0; i < 40; i++) { all[i].a = i; all[i].b = i * 100; }
        uint8 buf[300]; memcpy(&buf[4], all, sizeof(struct part) * 40);
        part* got = (part*)&buf[4]; got[2].a = 7; int32 sum = got[2].a;
        for (int32 i = 0; i < 40; i++) sum += got[i].b;
        return sum + got->b; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(78_007));
}

#[test]
fn structs_come_out_of_a_buffer() {
    let text = "struct part { int16 a; int32 b; }; int32 f(int32 a) { part all[3] = {}; part back[3];
        for (int32 i = 0; i < 3; i++) { all[i].a = i; all[i].b = i * 100; }
        uint8 buf[64]; memcpy(&buf[4], &all, sizeof(struct part) * 3); memcpy(back, &buf[4], sizeof(struct part) * 3);
        return back[1].b + back[2].b * 10 + back[2].a; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(2102));
}

#[test]
fn texts_can_be_written_behind_others() {
    let result = run("char out[40]; strcpy(out, \"blue\"); size_t n = strlen(out); strncpy(&out[n], \"sky\", 4);
        sprintf(&out[2], \"%s%d\", \"ack\", 7); return strcmp(out, \"black7\") == 0 ? strlen(out) : -1;");
    assert_eq!(result.unwrap(), 6);
}

#[test]
fn scans_texts_into_variables() {
    let text = "struct place { int16 x; }; place at;
        int32 f(int32 a) { char map[16] = \"\", who[24] = \"\"; int16 x = 0, y = 0; long big = 0; float part = 0;
            int32 n = sscanf(\"prontera 150 20\", \"%15s %6hd %6hd\", map, &x, &y);
            if (n != 3 || strcmp(map, \"prontera\") != 0 || x != 150 || y != 20) return 1;
            if (sscanf(\"\", \"%d\", &a) != -1 || a != 9) return 2;
            if (sscanf(\"7 Big Bob\", \"%hd %23[^\\n]\", &at.x, who) < 2 || at.x != 7 || strcmp(who, \"Big Bob\") != 0) return 3;
            if (sscanf(\"xff 1.5\", \"x%16lx %f\", &(big), &part) != 2 || big != 255 || part * 2 != 3) return 4;
            const char* message = who; while (*message && !ISSPACE(*message)) ++message;
            if (strcmp(message, \" Bob\") != 0) return 5;
            if (strcmp(map + 3, \"ntera\") != 0 || strlen(map + (x - 148)) != 6) return 6;
            return atof(\"12.75x\") * 100; }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(1275));
}

#[test]
fn chooses_by_the_kind_of_argument() {
    let text = "struct item { int32 a; }; struct item_data { int32 b; };
        struct db { int32 x; int32 link(struct item& it, std::shared_ptr<item_data>& data) { return it.a * 100 + data->b; }
            int32 link(std::shared_ptr<item_data>& data) { struct item it = {}; it.a = 7; return this->link(it, data); }
            int32 link(struct item& it) { std::shared_ptr<item_data> d = std::make_shared<item_data>(); d->b = 3; return link(it, d); } };
        int32 f(int32 a) { db all; struct item it = {}; it.a = a; std::shared_ptr<item_data> d = std::make_shared<item_data>(); d->b = 5;
            return all.link(it) * 1000 + all.link(d); }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(903_705));
}

#[test]
fn functions_wait_in_tables() {
    let text = "#define DEF(x) { #x, do_ ## x, nullptr, 3 }
        typedef int32 (*Doer)(const int32 a, const char* text);
        typedef struct Info Info;
        struct Info { char name[50]; Doer func; char* rights; uint8 limits; };
        static int32 do_it(const int32 a, const char* text) { return a * 2 + strlen(text); }
        Info* kept;
        void fill() {
            Info all[] = { DEF(it), };
            Info* one;
            CREATE(one, Info, 1);
            safestrncpy(one->name, all[0].name, sizeof(one->name));
            one->func = all[0].func;
            one->limits = all[0].limits;
            kept = one;
        }
        int32 f(int32 a) { fill(); Info* info; info = kept; if ((info->func(a, info->name) != 0)) return info->func(a, info->name); return -1; }".replace('\r', "");
    let program = program(&text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(20));
}

#[test]
fn sorts_like_in_c() {
    let text = "struct item { int32 a; };
        int32 by_number(const void* a, const void* b) { return (*(uint32*)a - *(uint32*)b); }
        int32 by_item(const void* a, const void* b) { struct item* x = (struct item*)a; struct item* y = (struct item*)b; return y->a - x->a; }
        int32 f(int32 a) {
            uint32* list; CREATE(list, uint32, 4); list[0] = a; list[1] = 4; list[2] = 1; list[3] = 2;
            qsort(list, 3, sizeof(uint32), by_number);
            struct item all[2]; all[0].a = 3; all[1].a = 5;
            qsort(all, 2, sizeof(struct item), by_item);
            std::vector<uint16> back; back.push_back(7); back.push_back(8);
            std::sort(back.rbegin(), back.rend());
            char name[20] = {0}; const char* end = strchr(\"ab:c\", ':');
            name[0] = 'x';
            return ((((list[0] * 10 + list[1]) * 10 + list[2]) * 10 + list[3]) * 10 + all[0].a) * 100 + back[0] * 10 + strlen(name);
        }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(9)]).unwrap(), Value::Int(1_492_581));
}

#[test]
fn only_safe_copies_keep_room_for_the_end() {
    let result = run("char a[8], b[8], c[8]; strncpy(a, \"abcdef\", 3); safestrncpy(b, \"abcdef\", 3); strcpy(c, \"x\");
        strncat(c, \"abcdef\", 2); strcat(c, a);
        return strcmp(a, \"abc\") == 0 && strcmp(b, \"ab\") == 0 && strcmp(c, \"xababc\") == 0 ? safestrnlen(\"abcdef\", 4) : -1;");
    assert_eq!(result.unwrap(), 4);
}

#[test]
fn text_is_trimmed_in_place() {
    let text = "char* trim(char* str) {
            size_t start; size_t end;
            for( start = 0; str[start] && ISSPACE(str[start]); ++start )
                ;
            for( end = strlen(str); start < end && str[end-1] && ISSPACE(str[end-1]); --end )
                ;
            if( start == end ) *str = '\\0';
            else { str[end] = '\\0'; memmove(str,str+start,end-start+1); }
            return str;
        }
        int f(int n) {
            char a[24]; char b[24];
            safestrncpy(a, n ? \"  Smoke \" : \"Smoke\", 24); trim(a); safestrncpy(b, a, 24); trim(b);
            return strcmp(b, \"Smoke\") == 0 ? strlen(b) : -1;
        }";
    let program = program(text);
    for padded in [0, 1] {
        let mut world = World { state: program.state(), ..World::default() };
        assert_eq!(program.call(&mut world, "f", &mut [Value::Int(padded)]).unwrap(), Value::Int(5));
    }
}

#[test]
fn letters_with_a_backslash() {
    let result = run("char a[8]; safestrncpy(a, \"Heroes\", 8);
        return '\\r' * 1000 + '\\t' * 100 + (stristr(a, \"RO\") != nullptr) * 10 + (stristr(a, \"x\") != nullptr);");
    assert_eq!(result.unwrap(), 13_910);
}

/// Bytes that are set fill numbers and enums the way they do in memory.
#[test]
fn memory_is_set_to_a_value() {
    for (code, wanted) in [
        ("int16 v[4]; memset(v, -1, sizeof(v)); return v[0] + v[3];", -2),
        (
            "int32 v[4] = { 1, 2, 3, 4 }; memset(v, 0, 2 * sizeof(int32)); return v[0] + v[1] * 10 + v[2] * 100 + v[3] * 1000;",
            4300,
        ),
        ("uint8 v[4]; memset(v, 7, 2); return v[0] + v[1] + v[2];", 14),
        ("return strtol(\"0x1F\", nullptr, 16) + strtol(\"0x81\", nullptr, 0) + strtol(\"-5\", nullptr, 10);", 155),
        ("return strtol(\"017\", nullptr, 0) + strtoul(\"ff\", nullptr, 16) + strtol(\"x\", nullptr, 0);", 270),
        (
            "point a, b; a.x = 1; a.y = 2; b.x = 3; b.y = 4; std::swap(a, b); return a.x * 1000 + a.y * 100 + b.x * 10 + b.y;",
            3412,
        ),
        ("std::string s = \"a#b#\"; return s.find('#', 2) * 10 + s.find('#');", 31),
        ("char t[32]; sprintf(t, \"%+d %03d %x\", 5, -5, -1); return strcmp(t, \"+5 -05 ffffffff\") == 0;", 1),
        ("return log10(1000) + 0.5;", 3),
        ("unsigned char v[][7] = { \"Small\", \"Big\" }; return strcmp((char*)v[1], \"Big\") * 10 + strlen(v[0]);", 5),
        ("unsigned char v[3] = { 1, 2, 3 }; return v[0] + v[2];", 4),
    ] {
        assert_eq!(run(code).unwrap(), wanted, "{code}");
    }
}

#[test]
fn floats_are_rounded() {
    for (code, wanted) in [
        // 0.3f is a little more than 0.3.
        (
            "double time = 1000; int32 cut = 30; time = time * (1 - (float)min(cut, 100) / 100); return (int32)time;",
            699,
        ),
        (
            "double time = 1000; int32 cut = 30; time = time * (1 - (double)min(cut, 100) / 100); return (int32)time;",
            700,
        ),
        ("float f = 0.1; double d = 0.1; return f == d;", 0),
        ("float f = 0.1f; return f == 0.1f && f != 0.1;", 1),
        ("float f = 16777216; f += 1; return f == 16777216;", 1),
        ("float f = 16777216; f++; return f == 16777216;", 1),
        ("int32 big = 16777217; return (int32)(float)big;", 16777216),
        ("int64 hp = 123456789; hp = (int64)floor((float)(hp * 1.4f)); return hp;", 172839504),
        ("float a = 3, b = 7; double c = a / b; return c == 3.0 / 7;", 0),
        ("float a = 3; double b = 7; return a / b == 3.0 / 7;", 1),
        ("narrow n{}; n.f = 0.1; return n.f == 0.1f;", 1),
        ("narrow n{}; n.f = 0.1; n.f *= 3; return n.f == 0.1f * 3.0f && n.f != 0.1 * 3;", 1),
        ("return third(3) == 1.0f && third(1) != 1.0 / 3;", 1),
        ("return sizeof(float) * 10 + sizeof(double);", 48),
        ("double d = a > 5 ? 1 : 0.5; return (a > 5 ? 1 : 0.5) / 2 * 100 + d;", 51),
        ("return (int32)3e9 == INT_MIN && (uint32)3e9 == 3000000000;", 1),
        ("double d = {}; float f = {}; return d + f + 1;", 1),
    ] {
        let program = program(&format!(
            "#define min(a, b) (((a) < (b)) ? (a) : (b))\nstruct narrow {{ float f; }}; float third(float x) {{ return x / 3; }} int32 f(int32 a) {{ {code} }}"
        ));
        let mut world = World { state: program.state(), ..World::default() };
        assert_eq!(program.call(&mut world, "f", &mut [Value::Int(7)]).unwrap().int().unwrap(), wanted, "{code}");
    }
}

/// What does not fit is cut off, and a number without a sign has none after
/// any calculation either.
#[test]
fn whole_numbers_have_their_size() {
    for (code, wanted) in [
        ("uint8 x = 255; x++; return x;", 0),
        ("uint8 x = 0; return x-- * 1000 + x;", 255),
        ("uint16 x = 0; return --x;", 65535),
        ("int8 x = 127; ++x; return x;", -128),
        ("uint16 x = 1; while (x-- > 0) {} return x;", 65535),
        ("uint8 x = 200; x += 100; return x;", 44),
        ("uint32 x = 3, y = 5; return (x - y) > 0;", 1),
        ("uint32 x = 3, y = 5; int64 z = x - y; return z == 4294967294;", 1),
        ("uint16 x = 3, y = 5; return x - y;", -2),
        ("uint32 x = 3; return x < -1;", 1),
        ("uint32 x = -1; return x == -1;", 1),
        ("uint16 x = -1; return x == -1;", 0),
        ("int32 x = -1; uint32 y = 5; return x < y;", 0),
        ("int64 x = -1; uint32 y = 5; return x < y;", 1),
        ("int16 x = -1; uint16 y = 5; return x < y;", 1),
        ("std::vector<int32> v; return 3 < v.size() - 1;", 1),
        ("std::vector<int32> v; int32 x = -1; return x < v.size();", 0),
        ("uint32 x = 4000000000; return x * 2 == 3705032704;", 1),
        ("uint32 x = 4000000000; return (x + x) / 1000000;", 3705),
        ("uint32 x = 7; return x / -2;", 0),
        ("uint32 x = 7; return -x / 1000000000;", 4),
        ("uint32 x = 0; return ~x / 1000000000;", 4),
        ("uint64 x = -1; return (x >> 60) + (x > 5) * 100 + (x / 2 > 5) * 1000;", 1115),
        ("int64 x = -16; return x >> 2;", -4),
        ("return -7 / 2 * 100 + -7 % 3;", -301),
        ("return 7 % -3 * 10 + -7 / -2;", 13),
        ("uint32 flags = 0xff; return flags & ~0x0f;", 0xf0),
        ("uint32 flags = 1u << 31; return flags >> 31;", 1),
        ("unit u; u.small = 0; u.small--; return u.small;", 255),
        ("unit u; return (u.small = 300);", 44),
        ("unit u; int32 n = u.small = 300; return n;", 44),
        ("unit u; u.at.x = 32767; u.at.x++; return u.at.x;", -32768),
        ("unit u; u.at.x = 5; uint32 big = 4294967295; return u.at.x < big;", 1),
        ("unit u; unit* p = &u; p->at.x = -1; uint32 one = 1; return p->at.x < one;", 0),
        ("int16 x = 0; int16* p = &x; *p = 40000; return x;", -25536),
        ("uint8 x = 250; uint8* p = &x; *p += 10; (*p)--; return x;", 3),
        ("uint32 x = 5; int32 y = -1; return (a > 5 ? y : x) > 100;", 1),
        ("auto cut = [](uint8 x) { return x * 2; }; return cut(300);", 88),
        ("return tiny(300) + tiny(-1);", 44 + 255),
        ("e_big b = BIG; return b - 4294967295 == 1;", 0),
        ("auto x = units[0].last; uint32 y = 1; units[0].last = -1; auto z = units[0].last; return z < y;", 0),
        ("std::vector<uint32> v; v.push_back(3); uint32 five = 5; return (v[0] - five) / 1000000000;", 4),
        ("std::vector<uint32> v; v.push_back(3); for (auto x : v) { return (x - 5) / 1000000000; } return 0;", 4),
        ("std::shared_ptr<unit> p = std::make_shared<unit>(); p->id = -1; uint32 y = 1; return p->id < y;", 0),
    ] {
        let program = program(&format!(
            "enum e_big : uint32 {{ BIG = 1 }}; uint8 tiny(int32 x) {{ return x; }} int32 f(int32 a) {{ {code} }}"
        ));
        let mut world = World { state: program.state(), hp: 50, ..World::default() };
        assert_eq!(program.call(&mut world, "f", &mut [Value::Int(7)]).unwrap().int().unwrap(), wanted, "{code}");
    }
}

#[test]
fn sorted_maps_go_by_their_key() {
    let join = "std::string s; for (const auto& [key, value] : m) { s += std::to_string(key); s += ' '; }";
    for (kind, keys, wanted) in [
        ("std::map<int32, int32>", "5, -3, 9, 0", "-3 0 5 9 "),
        ("std::map<uint64, int32>", "5, -1, 3", "3 5 -1 "),
        ("std::map<uint16, int32>", "5, 65535, 3", "3 5 65535 "),
        ("std::unordered_map<int32, int32>", "5, -3, 9, 0", "5 -3 9 0 "),
    ] {
        let code = format!("{kind} m; for (auto k : {{ {keys} }}) m[k] = 1; {join} return s == \"{wanted}\";");
        assert_eq!(run(&code).unwrap(), 1, "{kind}");
    }
    let texts =
        "std::map<std::string, int32> m; m[\"b\"] = 2; m[\"a\"] = 1; m[\"B\"] = 3; m[\"ab\"] = 4; m[\"a\"] = 5;";
    let code = format!("{texts} int32 s = 0; for (auto& it : m) s = s * 10 + it.second; return s;");
    assert_eq!(run(&code).unwrap(), 3542);
    // Large ones, with entries that go again.
    let many = "std::map<int32, int32> m; for (int32 i = 0; i < 100; i++) m[i * 37 % 101] = i; m.erase(50); m.erase(m.begin());
        int32 last = -1, bad = 0; for (auto& it : m) { if (it.first <= last || m[it.first] != it.second) bad++; last = it.first; }
        return bad * 1000 + m.size();";
    assert_eq!(run(many).unwrap(), 98);
    let set = "std::set<std::string> s; s.insert(\"go\"); s.insert(\"at\"); s.insert(\"go\"); s.insert(\"by\");
        std::string all; for (const auto& it : s) all += it; return all == \"atbygo\";";
    assert_eq!(run(set).unwrap(), 1);
    let copied = "std::unordered_map<int32, int32> m; m[3] = 1; m[1] = 2; std::map<int32, int32> s(m.begin(), m.end());
        return s.begin()->first * 10 + s.size();";
    assert_eq!(run(copied).unwrap(), 12);
}

#[test]
fn entries_are_removed_and_sorted() {
    let list = "std::vector<int32> v = { 4, 7, 6, 7, 8 };";
    let all = "int32 s = 0; for (auto x : v) s = s * 10 + x; return s;";
    for (code, wanted) in [
        ("v.erase(std::remove_if(v.begin(), v.end(), [&](const int32& x) { return x == a; }), v.end());", 468),
        ("v.erase(std::remove_if(v.begin(), v.end(), [](int32 x) { return x > 9; }), v.end());", 47678),
        ("v.erase(std::remove_if(v.begin(), v.end(), [](int32 x) { return true; }), v.end());", 0),
        ("v.erase(std::remove(v.begin(), v.end(), 7), v.end());", 468),
        ("std::erase_if(v, [](int32 x) { return x % 2 == 0; });", 77),
        ("std::sort(v.begin(), v.end());", 46778),
        ("std::stable_sort(v.begin(), v.end(), [](int32 x, int32 y) { return x % 2 > y % 2; });", 77468),
        // One that contradicts itself does no harm.
        ("std::sort(v.begin(), v.end(), [](int32 x, int32 y) { return true; }); v.resize(1); v[0] = 1;", 1),
    ] {
        assert_eq!(run(&format!("{list} {code} {all}")).unwrap(), wanted, "{code}");
    }
    let structs = "std::vector<point> v; v.push_back({ 1, 2 }); v.push_back({ 3, 4 }); v.push_back({ 5, 6 });
        v.erase(std::remove_if(v.begin(), v.end(), [&](point& p) { return p.x == 3; }), v.end());
        return v.size() * 100 + v[0].y * 10 + v[1].y;";
    assert_eq!(run(structs).unwrap(), 226);
    let maps = "std::unordered_map<int32, int32> m; for (int32 i = 0; i < 9; i++) m[i] = i;
        return std::erase_if(m, [](auto& it) { return it.second > 2; }) * 10 + m.size();";
    assert_eq!(run(maps).unwrap(), 63);
}

#[test]
fn lists_start_with_a_length() {
    let text = "int32 f(int32 a) { size_t count = 3;
        struct check { int32 idx; uint32 card[4]; check() : idx(7), card() {} };
        std::vector<check> list(count); list[1].idx = 5; list[2].card[3] = 2;
        std::vector<int32> plain(4), filled(2, 6), copy(filled); plain[3] = 1; copy[0] = 1;
        std::vector<int32> part(copy.begin() + 1, copy.end());
        return list.size() * 100000 + list[0].idx * 10000 + list[1].idx * 1000 + list[2].card[3] * 100
            + plain.size() * 10 + plain[0] + plain[3] + filled[0] + copy[0] + part[0] + part.size(); }";
    let program = program(text);
    let mut world = World { state: program.state(), ..World::default() };
    assert_eq!(program.call(&mut world, "f", &mut [Value::Int(7)]).unwrap(), Value::Int(375_255));
}

#[test]
fn literals_have_escapes() {
    for (code, wanted) in [
        (r#"return '\0' + '\7' + '\12' + '\x1f' + '\e' + '\a';"#, 7 + 10 + 31 + 27 + 7),
        (r#"return '\\' * 1000 + '\'' * 10 + '"' - '\"';"#, 92_390),
        (r#"return '\255';"#, -83),
        (r#"const char* t = "\x41\102\"\\\0330"; return strlen(t) * 1000 + t[0] + t[1] + t[4];"#, 6000 + 65 + 66 + 27),
        (r#"const char* t = "\x41" "1" "\60" "0"; return strcmp(t, "A100") == 0;"#, 1),
        (
            r#"char t[64]; sprintf(t, "%" PRIu32 " of %" PRId64 "/%" PRIu64, a, 5, 6); return strcmp(t, "7 of 5/6") == 0;"#,
            1,
        ),
        (r#"char t[64]; sprintf(t, "x" CL_RESET "%d", a); return strcmp(t, "x7") == 0;"#, 1),
    ] {
        assert_eq!(run(code).unwrap(), wanted, "{code}");
    }
}

#[test]
fn numbers_are_read_from_texts_like_in_c() {
    for (code, wanted) in [
        ("return strtol(\"99999999999999999999\", nullptr, 10) == INT64_MAX;", 1),
        ("return strtol(\"-99999999999999999999\", nullptr, 10) < -9223372036854775807;", 1),
        ("return strtol(\"-9223372036854775807\", nullptr, 10) == -9223372036854775807;", 1),
        ("uint32 x = strtoul(\"99999999999999999999\", nullptr, 10); return x == 4294967295;", 1),
        ("uint32 x = strtoul(\"-1\", nullptr, 10); return x == 4294967295;", 1),
        ("uint32 x = strtoul(\"4294967297\", nullptr, 10); return x;", 1),
        ("return strtoul(\"18446744073709551615\", nullptr, 10) >> 60;", 15),
        ("return atoi(\"4294967297\") * 10 + atoi(\" \\t+5x\") + atoi(\"-\") + atoi(\"\");", 15),
        ("return atoi(\"99999999999999999999\");", -1),
        ("return atoi(\"\\xa0 5\");", 0),
        ("char* end; int32 v = strtol(\"501x\", &end, 0); return v * 10 + (*end == 'x');", 5011),
        ("char* end; int32 v = strtol(\"x\", &end, 0); return v * 10 + (*end == 'x');", 1),
        (
            "int32 t = 0, k = 0; const char* p = \"5000x\"; return (sscanf(p, \"%11d%n\", &t, &k) == 1 && p[k] == 'x') * 10000 + t + k;",
            15004,
        ),
        ("return strcmpi(\"ABC\", \"abc\") == 0 && strcmpi(\"\\xc0\", \"\\xe0\") != 0;", 1),
    ] {
        assert_eq!(run(code).unwrap(), wanted, "{code}");
    }
}

#[test]
fn printed_texts_fit_their_room() {
    for (code, wanted) in [
        ("char t[6]; int32 n = snprintf(t, sizeof(t), \"%s\", \"abcdefgh\"); return n * 10 + strlen(t);", 85),
        ("char t[6]; int32 n = safesnprintf(t, sizeof(t), \"%s\", \"abcdefgh\"); return n * 10 + strlen(t);", -5),
        ("char t[6]; int32 n = safesnprintf(t, sizeof(t), \"%s\", \"abcde\"); return n * 10 + strlen(t);", 55),
        (
            "char t[40]; sprintf(t, \"%d %u %hd %hu\", 4294967295, -1, 40000, -1); return strcmp(t, \"-1 4294967295 -25536 65535\") == 0;",
            1,
        ),
        (
            "char t[40]; sprintf(t, \"%lld %llu %ld\", 5000000000, 5000000000, -5000000000); return strcmp(t, \"5000000000 5000000000 -5000000000\") == 0;",
            1,
        ),
        (
            "char t[40]; sprintf(t, \"%02.02f|%.03f|%7d|%-4s|%02X|%i\", 5.255, 1.0, 5, \"ab\", 10, 3); return strcmp(t, \"5.25|1.000|      5|ab  |0A|3\") == 0;",
            1,
        ),
        ("char t[40]; sprintf(t, \"%.2f%%\", (float)1 / 3 * 100); return strcmp(t, \"33.33%\") == 0;", 1),
    ] {
        assert_eq!(run(code).unwrap(), wanted, "{code}");
    }
}

#[test]
fn numbers_may_be_named_with_std() {
    let code = "std::string name = \"ab#cd\"; std::size_t at = name.find(\"#\");
        if (at != std::string::npos) name = name.substr(0, at);
        return name.length() * 10 + at;";
    assert_eq!(run(code).unwrap(), 22);
}
