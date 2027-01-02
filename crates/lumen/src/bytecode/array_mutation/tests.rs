use crate::{bytecode::Tier, Completion, Engine};
fn eval(source: &str, tier: Tier) -> String {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    super::HITS.set(0);
    match engine
        .eval(source, false)
        .unwrap_or_else(|e| panic!("{}", e.message))
    {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
#[test]
fn private_slice_mutations_match_interpreter() {
    for body in [
        "a.unshift(n+j); z+=a.pop(); z+=a.splice(3,1,a.shift())[0]",
        "z+=a.push(a.shift()); z+=a[0]+a.splice(2,1,z)[0]",
        "z+=a.unshift(a.pop())+a.shift(); a.push(n+z)",
    ] {
        let source = format!(
            r#"
            const input=Array.from({{length:31}},(_,i)=>i*3);
            function compute(n){{
                const a=input.slice();
                let z=n;
                for(let j=2;j<11;j++){{{body}}}
                return z+a[5]
            }}
            function drive(){{
                let out=[];
                for(let i=0;i<25;i++){{input[8]=i;out.push(compute(i))}}
                return out.join()+":"+input.join()
            }}
            drive()
        "#
        );
        assert_eq!(
            eval(&source, Tier::Interp),
            eval(&source, Tier::Jit),
            "{body}"
        );
        assert!(super::HITS.get() > 0, "missed {body}");
    }
}

#[test]
fn private_slice_rechecks_methods_species_and_bounds() {
    let source = r#"
        const input=Array.from({length:19},(_,i)=>i);
        function compute(x){
            const a=input.slice();
            let sum=0;
            for(let k=0;k<4;k++){
                a.unshift(x+k);
                sum+=a.pop();
                sum+=a.splice(2,1,a.shift())[0];
            }
            return sum+a[2]
        }
        const log=[];
        function drive(x){log.push(compute(x))}
        for(let i=0;i<25;i++)drive(i);
        const original=Array.prototype.shift;
        Array.prototype.shift=function(){log.push("shift");return original.call(this)+7};
        drive(1);
        Array.prototype.shift=original;
        input.constructor={get [Symbol.species](){log.push("species");return Array}};
        drive(2);
        delete input.constructor;
        input.length=5;
        drive(3);
        Object.defineProperty(input,1,{get(){log.push("read");return 4}});
        drive(4);
        input.slice=()=>[8,9,10,11,12,13,14,15];
        drive(5);
        log.join("|")
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(super::HITS.get() > 0);
}

#[test]
fn caller_owned_queues_and_dynamic_bounds() {
    for body in [
        "a.push(a.shift())",
        "a.unshift(i * 0.5); a.pop()",
        "a.push(i); a.push(a[0] - i)",
        "x += a.shift(); y -= a.pop()",
        "x += a.splice(i,1,y)[0]; y += x / 2",
    ] {
        let source = format!(
            r#"
            function edit(a, start, stop) {{
                let x=1.25, y=-2, alias=a;
                for(var i=start; i<stop; ++i){{{body}}}
                return [alias===a,i,x,y,alias.length,alias.join()].join(":");
            }}
            let log=[];
            for(let k=1;k<=12;k++){{
                let input=Array.from({{length:35}},(_,j)=>j+0.25);
                log.push(edit(input,1,k),input.join());
            }}
            log.join("|")
        "#
        );
        assert_eq!(
            eval(&source, Tier::Interp),
            eval(&source, Tier::Jit),
            "{body}"
        );
        assert!(super::HITS.get() > 0, "missed {body}");
    }
}

#[test]
fn fallback_preserves_partial_effects_and_custom_species() {
    let source = r#"
        const log=[];
        function edit(queue, count){
            let z=0;
            for(let i=0;i<count;i++){
                queue.push(i);
                z+=queue.splice(i,1,queue.shift())[0];
            }
            return z
        }
        function drive(a){
            try { log.push(edit(a,5)) } catch(e) { log.push(e.name) }
            log.push(a.join())
        }
        for(let j=0;j<10;j++)drive([1,2,3,4,5,6]);
        drive([2,3]);
        const locked=[3,5,6,7,8];
        Object.defineProperty(locked,2,{writable:false});
        drive(locked);
        const custom=[1,2,3,4,5,6];
        custom.constructor={get [Symbol.species](){log.push("species");return Array}};
        drive(custom);
        drive([1,,2,3,4]);
        log.join("|")
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(super::HITS.get() > 0);
}
