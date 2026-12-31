use lumen::{Completion, Engine};

fn check(js: &str) {
    match Engine::new().eval(js, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, "passed"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn parsed_documents_have_independent_nested_ownership() {
    check(
        r#"
        const text = '{"pad":"' + "a".repeat(5000) + '","n":-0,"list":[{"a":1},[null,true],{"a":1}],"x":2,"x":3,"__proto__":{"b":4}}';
        for(let i=0;i<8;i++){
            const t=JSON.parse(text), original=JSON.parse(text);
            if(t===original || t.list===original.list || t.list[0]===t.list[2] ||
               !Object.is(t.n,-0) || t.x!==3 || t.__proto__.b!==4 ||
               Object.getPrototypeOf(t)!==Object.prototype) throw Error("shared or lost data");
            t.list[0].a=9;
            t.list[1].push("b");
            delete t.x;
            if(t.list[0].a!==9 || original.list[0].a!==1 || original.list[1].length!==2 ||
               t.list[2].a!==1 || original.x!==3) throw Error("mutation");
        }
        const revived=JSON.parse(text,(key,value)=>key==="x"?7:value);
        if(revived.x!==7) throw Error("reviver");
        let bad=false;try{JSON.parse(text+"!")}catch(e){bad=e instanceof SyntaxError}
        if(!bad) throw Error("invalid accepted");
        const changed = text.replace('"a":1','"a":6');
        if(JSON.parse(changed).list[0].a!==6) throw Error("stale");
        'passed'
    "#,
    )
}

#[test]
fn encoded_batches_recheck_properties_prototypes_and_elements() {
    check(
        r#"
        const rows=Array.from({length:200},(_,i)=>({id:i,name:"record"+i,active:true}));
        function warm(){
          const ref=JSON.stringify(rows,null,0);
          for(let i=0;i<4;i++)if(JSON.stringify(rows)!==ref) throw Error("unstable");
        }
        warm();
        rows[199].name+="!";
        if(JSON.parse(JSON.stringify(rows))[199].name!=="record199!") throw Error("append");
        warm(); rows[1].id=42; if(JSON.parse(JSON.stringify(rows))[1].id!==42) throw Error("number");
        warm(); rows[3]={id:3,name:"t",active:false};
        if(JSON.parse(JSON.stringify(rows))[3].active!==false) throw Error("replacement");
        warm(); Array.prototype.toJSON=function(){return 5};
        if(JSON.stringify(rows)!=="5")throw Error("array hook");
        delete Array.prototype.toJSON;
        warm(); Object.prototype.toJSON=function(){return 6};
        if(JSON.stringify(rows)!=="6")throw Error("object hook");
        delete Object.prototype.toJSON;
        warm(); let calls=0;
        Object.defineProperty(rows[17],"id",{get(){calls++;return 13},configurable:true});
        if(JSON.parse(JSON.stringify(rows))[17].id!==13||calls!==1)throw Error("getter");
        Object.defineProperty(rows[17],"id",{value:17,enumerable:true});
        warm(); Object.defineProperty(rows[17],"id",{enumerable:false});
        if("id" in JSON.parse(JSON.stringify(rows))[17])throw Error("descriptor");
        Object.defineProperty(rows[17],"id",{enumerable:true});
        warm(); delete rows[8]; if(JSON.parse(JSON.stringify(rows))[8]!==null) throw Error("hole");
        'passed'
    "#,
    )
}
