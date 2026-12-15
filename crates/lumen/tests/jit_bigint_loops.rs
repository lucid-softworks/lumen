//! Compare optimized loops with both lower tiers, including late guard failures.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(0);
        match e.eval(source, false).unwrap() {
            Completion::Value(result) => {
                assert_eq!(&result, expected.get_or_insert(result.clone()), "{tier:?}");
            }
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn polynomial_remainders_and_quotient_sums() {
    check(
        r#"
        function iterate(x,k,b,d,q,n) {
            let sum=3n;
            let i=1;
            for(;i<=n;i++) {
                x=(x*k+b)%d;
                sum+=x/q;
            }
            return [i,x,sum].join(':');
        }
        function quadratic(x,d) {
            for(let i=0;i<23;i++) x=((x+2n)*(x-3n)+x)%d;
            return x;
        }
        const results=[];
        for (const d of [1n,-2n,3n,7n,16n,999983n,2147483647n,4294967291n,2n**70n]) {
            for (const k of [-31n,1n,27n]) {
                results.push(iterate(-d,k,-19n,d,-7n,31),iterate(9n,k,1n,d,4n,0));
            }
            results.push(quadratic(13n,d));
        }
        let calls=0;
        results.push(iterate(4n,{valueOf(){calls++;return 5n}},2n,11n,2n,6),calls);
        for(const [d,q] of [[0n,1n],[1n,0n],[9,3n]]) {
            try {iterate(9n,3n,5n,d,q,2)} catch(e) {results.push(e.name)}
        }
        results.join('|')
    "#,
    );
}

#[test]
fn shifts_temporaries_and_width_guards() {
    check(
        r#"
        function changeLimit(x,n) {
            let i=0;
            for(;i<n;i++) {
                x ^= 7n;
                n = 2n;
            }
            return [x,i,n].join(':');
        }
        let mask, factor, width;
        function mix(x,n) {
            let product=0n;
            for(let i=0;i<n;i++){
                product=x*factor;
                x=(product&mask)^(product>>width);
            }
            return [x,product].join(':');
        }
        function bits(x,d) {
            for(let i=0;i<17;i++) {
                x ^= x >> d;
                x=((x<<9n)+x*79n)&0xffffffffffffffffn;
            }
            return x;
        }
        const out=[];
        out.push(changeLimit(5n,9));
        for (const w of [64n,128n,192n,256n,512n,1024n,1088n,73n]) {
            width=w;
            mask=(1n<<w)-1n;
            factor=(mask/3n)|1n;
            out.push(mix(mask-17n,7), mix(-7n,3), mix(7n,0));
        }
        for (const d of [-1n,0n,1n,32n,64n,129n])
            out.push(bits(11n,d),bits(-7n,d),bits(1n<<130n,d));
        let log=0;
        factor={valueOf(){log++;return 3n}};
        out.push(mix(11n,4),log);
        out.join('|')
    "#,
    );
}

#[test]
fn euclidean_loop_and_pair_iterator_guards() {
    check(
        r#"
        const pairs=[[48n,18n],[87n,0n],[0n,3n],[13n,39n]];
        function fold() {
            let s=0n;
            for(let i=0;i<pairs.length;i++) {
                let [a,b]=pairs[i];
                while(b!==0n){let t=a%b; a=b; b=t;}
                s=s*5n+a;
            }
            return s;
        }
        function gcd(a,b) {
            let t=17n;
            while(b!==0n){t=a%b;a=b;b=t}
            return [a,b,t].join(':');
        }
        let out=[];
        for(let j=0;j<10;j++) out.push(fold());
        out.push(gcd(0n,0n),gcd(15n,0n),gcd(0n,99n),gcd(-12n,9n),
                 gcd((1n<<64n)-1n,17n),gcd(1n<<90n,5n));
        let log=[];
        pairs[3][Symbol.iterator]=function(){
            log.push('iterator');
            return {next(){return {value:7n,done:false}},
                    return(){log.push('close');return {}}};
        };
        out.push(fold(),log.join(','));
        pairs[3]=[18n,4n];
        Object.defineProperty(pairs[2],1,{get(){log.push('getter');return 8n}});
        out.push(fold(),log.join(','));
        pairs[3]=[1n,2];
        try {fold()} catch(e) {out.push(e.name)}
        out.join('|')
    "#,
    );
}

#[test]
fn literal_plans_do_not_share_state_or_mutate_aliases() {
    check(
        r#"
        function both(x, n) {
            let before=x;
            let sum=0n;
            for(let i=0;i<n;i++) x=(x*x+41n)%65521n;
            let middle=x;
            for(let j=0;j<n;j++){
                x=(x * -7n - 18n)%99n;
                sum+=x / -3n;
            }
            return [before,middle,x,sum].join(':');
        }
        function dynamic(x,a,b,m,n) {
            for(let i=0;i<n;i++) x=(a*x+b)%m;
            return x;
        }
        function fields(obj) {
            const x=obj.x;
            const saved=-x;
            return [obj.x,saved,both(x,17),x].join(':');
        }
        const out=[];
        const o={x:0n};
        for(let j=0;j<100;j++){
            const seed=BigInt(j);
            o.x=seed;
            out.push(fields(o),both(seed,j%17),dynamic(seed,seed+1n,seed*3n,seed+11n,21));
        }
        out.push(both(2n**100n,9),both(-21n,9),both(0n,0));
        try { out.push(both(3,3)) } catch(e) {out.push(e.name)}
        try { out.push(dynamic(1n,2n,3n,0n,31)) } catch(e) {out.push(e.name)}
        out.join('|')
    "#,
    );
}

#[test]
fn conversion_boundaries_and_replaced_builtins() {
    check(
        r#"
        function convert(x) {
            let n=BigInt(x);
            return n+':'+Number(n);
        }
        const out=[];
        for(const n of [-0,0,1,-1,-2147483648,2147483647,2147483648,
                        -2147483649,2**64,-(2**80),Number.MAX_VALUE,0.5,NaN,Infinity]){
            try {out.push(convert(n))} catch(e) {out.push(e.name)}
        }
        let log=0;
        out.push(convert({valueOf(){log++;return 13}}),log);
        BigInt=x=>{log++;return 7n};
        Number=x=>{log++;return 11};
        out.push(convert(8),log);
        out.join('|')
    "#,
    );
}

#[test]
fn independent_remainders_preserve_order_and_tail() {
    check(
        r#"
        function reduce(pairs) {
            let sum=1n;
            for(let i=0;i<pairs.length;i++) {
                let [a,b]=pairs[i];
                while(b!==0n){const r=a%b;a=b;b=r}
                sum=sum*3n+a;
            }
            return sum;
        }
        let pairs=[], out=[];
        for (let i=0n;i<13n;i++) {
            pairs.push([i*173n,(12n-i)*239n]);
            out.push(reduce(pairs));
        }
        pairs[2]=[1n<<63n,1n<<62n];
        out.push(reduce(pairs));
        out.join('|')
    "#,
    );
}
