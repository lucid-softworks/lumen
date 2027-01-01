use lumen::{bytecode::Tier, Completion, Engine};

fn run(tier: Tier, src: &str) -> String {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{tier:?} {name} {message}"),
    }
}

#[test]
fn ascii_prefixes_preserve_wide_paths_and_getters() {
    let source = r#"
    let slow = 0;
    function unitAt(i){
        const code = this.text.charCodeAt(i);
        if(code <= 127 || code >= 512) return code;
        slow++;
        return -1;
    }
    function classify(c, mode){
        if(c<34) return c===20;
        if(c<65) return false;
        if(c<91) return true;
        if(c<128) return c===95;
        slow++;
        return mode;
    }
    function count(obj, n) {
        let v=0;
        for(let i=0;i<n;++i){
            const x=obj.unitAt(i%8);
            v+=classify(x,!!(i&1)) ? 1:0;
        }
        return v;
    }
    const obj={text:"aBPq_2AZ",unitAt};
    const results=[];
    for(let i=0;i<20;i++) results.push(count(obj,1200));
    obj.text="ABéß_ℤ😉";
    results.push(count(obj,1200));
    obj.text="AZ";
    results.push(count(obj,1200));
    const saved=String.prototype.charCodeAt;
    String.prototype.charCodeAt=function(i){slow++;return 67;};
    results.push(count(obj,1200));
    String.prototype.charCodeAt=saved;
    Object.defineProperty(obj,"text",{get(){slow++; return "BbCcDDFF"}});
    results.push(count(obj,1200));
    results.push(slow);
    results.join(":")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}

#[test]
fn nested_integer_tests_keep_side_exits_and_reassigned_callees() {
    let source = r#"
    let slow = 0;
    function accepts(c, other){
        if(c<35) return c===0;
        if(c<60) return false;
        if(c<84) return true;
        if(c<126) return c===95;
        if(c<191) return c!==156;
        slow++;
        return other;
    }
    function check(v,n) {
        let count = 0;
        for(let i=0;i<n;++i) {
            if(accepts(v[i%v.length], (i&1)===1)) count+=i+1;
        }
        return count;
    }
    const a=Array.from({length:256},(_,i)=>i);
    a.push(-1, -0, NaN, 63.5, 95.1, 257, Infinity, 12345678901);
    const results=[];
    for(let i=0;i<30;i++) results.push(check(a,350));
    a[0]={valueOf(){slow++; return 65}};
    a[9]="63";
    results.push(check(a,350));
    accepts=function(n){slow++;return n===12};
    results.push(check(a,350),slow);
    results.join(",")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}

#[test]
fn paired_cursor_fields_preserve_evaluation_order_and_receiver_changes() {
    let source = r#"
    function bounded(c) { return c.i < c.s.length && c.s.charCodeAt(c.i); }
    function read() { return this.s.charCodeAt(this.i); }
    const a = {i:1, s:"aBc", read}, b = {read, s:"def", i:2};
    const log = [];
    let sum = 0;
    for (let k=0; k<300; ++k) sum += bounded(a) + b.read();
    log.push(sum, bounded(b), read.call(a));
    a.s = "😀z";
    log.push(bounded(a), a.read());
    a.i = -1;
    log.push(a.read());
    a.i = {valueOf(){log.push("coerce"); return 0}};
    log.push(bounded(a), a.read());
    Object.defineProperty(a, "s", {get(){log.push("s");return "abc"}});
    Object.defineProperty(a, "i", {get(){log.push("i");return 2}});
    log.push(bounded(a), a.read());
    delete b.i;
    Object.setPrototypeOf(b, {get i(){log.push("inherited");return 1}});
    log.push(b.read());
    String.prototype.charCodeAt = function(n){log.push("new");return 99+n};
    log.push(bounded({i:0,s:"ok"}), read.call({s:"ok",i:0}));
    log.join(",")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}

#[test]
fn forwarding_character_calls_guard_both_methods_and_argument_order() {
    let source = r#"
    let slow = 0, log = [];
    function read(i) {
        const c = this.text.charCodeAt(i);
        if(c <= 127 || c > 500) return c;
        slow++;
        return -1;
    }
    function peek() { return this.read(this.index); }
    function run(c,n) {
        let sum = 0;
        for(let i=0;i<n;++i) {
            c.index = i & 3;
            sum += c.peek();
        }
        return sum;
    }
    const p = {read, peek};
    const c = Object.create(p);
    c.index = 0;
    c.text = "aBcd";
    log.push(run(c,2000));
    c.text = "aß😀";
    log.push(run(c,2000), slow);
    c.index = -1;
    log.push(c.peek());
    c.text = "abcd";
    c.index = 1;
    const orig = String.prototype.charCodeAt;
    String.prototype.charCodeAt = function(i){log.push("unit");return i+5};
    log.push(c.peek());
    String.prototype.charCodeAt = orig;
    p.read = function(i){log.push("replacement");return i-3};
    log.push(c.peek());
    p.read = read;
    log.push(run(c,1000));
    Object.defineProperty(c,"index",{get(){log.push("index");return 2},configurable:true});
    Object.defineProperty(p,"read",{get(){log.push("method");return read}});
    Object.defineProperty(c,"text",{get(){log.push("source");return "ABC"}});
    log.push(c.peek());
    Object.defineProperty(c,"index",{get(){log.push("throws");throw new Error("stop")}});
    try { c.peek() } catch(e) { log.push(e.message) }
    const other = {text:"wxyz", index:1, read, peek};
    log.push(run(other,1000));
    other.read = function(i){ return this.text[i] };
    log.push(other.peek());
    log.join(",")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}

#[test]
fn method_identity_side_exits_recheck_data_and_observe_effects() {
    let source = r#"
    let count = 0, log = [];
    function consume(token) {
        if(this.current === token) { count++; this.current = {}; return true; }
        else { return false; }
    }
    function deny(token) {
        if(token !== this) count += 3;
        return false;
    }
    function check(token) {
        if(this.current !== token) return true;
        count += 2;
        return false;
    }
    let a={}, b={}, obj={current:a,consume,check};
    function exercise(o, x) {
        for(let i=0;i<1500;i++) {
            if(o.consume(x)) ++count;
            if(o.check(x)) ++count;
        }
    }
    exercise(obj,b);
    log.push(obj.consume(a),obj.check(b),count);
    obj.current = b;
    log.push(obj.check(b),obj.consume(b));
    obj.current = obj;
    log.push(obj.consume(obj),obj.consume(consume));
    obj.current = "k";
    log.push(obj.consume("k"));
    obj.consume = deny;
    exercise(obj,b);
    obj.consume = consume;
    log.push(count);
    delete obj.current;
    Object.setPrototypeOf(obj,{current:a});
    log.push(obj.check(b),obj.consume(a));
    Object.defineProperty(obj,"current",{get(){log.push("getter");return b},configurable:true});
    log.push(obj.check(b),obj.consume(a));
    Object.defineProperty(obj,"current",{get(){throw new Error("stop")}});
    try { obj.consume(a) } catch(e) { log.push(e.message) }
    log.join(",")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}

#[test]
fn forwarding_uses_live_utf16_indices_and_respects_the_ascii_cutoff() {
    let source = r#"
    let slow = 0;
    function unit(i) {
        const c = this.s.charCodeAt(i);
        if(c <= 127 || c > 512) return c;
        slow++;
        return -1;
    }
    function point(i) { return this.s.codePointAt(i); }
    function peek() { return this.f(this.pos); }
    function scan(c) {
        let h = 0;
        for (let i=0; i<=c.s.length; i++) {
            c.pos = i;
            h = (h * 31 + (c.peek() | 0)) | 0;
        }
        return h;
    }
    const p = {peek, f:unit};
    const c = Object.create(p);
    c.s = "abc"; c.pos = 0;
    const out = [];
    for (let i=0; i<10; i++) {
        c.s = ("𐍈ßxyz\u007F\u0080"+i+"\udfff").repeat(25);
        p.f = unit;
        out.push(scan(c),slow);
        p.f = point;
        out.push(scan(c));
        c.pos = c.s.length;
        out.push(String(c.peek()));
        c.s = "q".repeat(90);
        out.push(scan(c));
    }
    out.join(",")
    "#;
    assert_eq!(run(Tier::Jit, source), run(Tier::Interp, source));
}
