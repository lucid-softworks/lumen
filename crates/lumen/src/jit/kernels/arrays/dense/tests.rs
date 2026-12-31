use super::HITS;
use crate::{bytecode::Tier, Engine};

fn engine() -> Engine {
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    HITS.set(0);
    e
}

#[test]
fn matrix_and_method_guards() {
    let mut e = engine();
    e.eval(
        r#"
    function blend(dst,rows,n,k){
        var i,j,total;
        for(i=0;i<n;i++){
            total=0;
            for(j=1-k;j<k;j++){
                if(i+j<0 || i+j>=n)continue;
                total+=dst[i+j]*rows[i][Math.abs(j)];
            }
            dst[i]=total;
        }
        return [i,j,total,dst];
    }
    var row=[1,0.5], rows=[row,row,row], data=[2,4,8];
    var result=blend(data,rows,3,2);
    if(result[3]!==data || data.join()!=="4,10,13")throw 1;
    if(blend(data,rows,0,2).slice(0,3).join()!=="0,,")throw 2;
    row[1]=0;
    if(blend(data,rows,3,2)[2]!==13)throw 3;
    "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() >= 2);
    e.eval(
        r#"
    var old=Math.abs,seen=0;
    Math.abs=function(n){seen++;return old(n)};
    blend(data,rows,3,2);
    if(seen!==7)throw 4;
    Math.abs=old;
    var alias=[1,2];
    blend(alias,[alias,alias],2,2);
    if(alias.join()!=="5,20")throw 5;
    var reads=0;
    Object.defineProperty(row,1,{get:function(){reads++;return 0}});
    blend(data,rows,3,2);
    if(reads!==4)throw 6;
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn late_exit_and_exceptions() {
    let mut e = engine();
    e.eval(
        r#"
    function update(a,b,n,m){
        var x,y;
        for(y=0;y<n;y++){
            for(x=0;x<m;x++)a[x]=a[x]+b[y][x];
        }
        return a;
    }
    var a=[1,2],b=[[0.5,1],[1,0.5]];
    if(update(a,b,2,2).join()!=="2.5,3.5")throw 1;
    "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() > 0);
    e.eval(
        r#"
    // Miss after speculative stores. Replay must not apply them twice.
    update(a,b,1,3);
    if(a.join()!=="3,4.5,NaN")throw 2;
    var calls=0, token={};
    b[0][1]={valueOf:function(){calls++;throw token}};
    try {update(a,b,1,2);throw 3} catch(e){if(e!==token)throw e}
    if(calls!==1 || a.join()!=="3.5,4.5,NaN")throw 4;
    var dst=[4,7];
    Object.defineProperty(dst,0,{writable:false});
    update(dst,[[1,1]],1,2);
    if(dst.join()!=="4,8")throw 5;
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn independent_lanes_and_tail() {
    let mut e = engine();
    e.eval(
        r#"
    function sum(data,w,n,m){
        var a,b,c,d,i,j;
        for(i=0;i<n;i++){
            a=0;b=0;c=0;d=0;
            for(j=0;j<m;j++){
                a+=data[j*4]*w[j];
                b+=data[j*4+1]*w[j];
                c+=data[j*4+2]*w[j];
                d+=data[j*4+3]*w[j];
            }
        }
        return [d,a,c,b];
    }
    var data=[1,2,4,8,16,32,64,128],w=[0.5,-0.25];
    if(sum(data,w,2,2).join()!=="-28,-3.5,-14,-7")throw 1;
    "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() > 0);
    e.eval(
        r#"
    data.pop();
    if(sum(data,w,1,2).join()!=="NaN,-3.5,-14,-7")throw 2;
    if(sum(data,w,0,2).join()!==",,,")throw 3;
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn counted_paths_and_invalidated_guards() {
    let mut e = engine();
    e.eval(
        r#"
    var values=[1,2,3,4,5], bound=5;
    function windowSum(begin,end,offset,rounds) {
        var sum=0,i,j;
        for(i=0;i<rounds;i++){
            for(j=begin;j<end;j++){
                if(j+offset<0 || j+offset>=bound)continue;
                sum+=values[j+offset];
            }
        }
        return [sum,i,j].join();
    }
    if(windowSum(-1,4,1,3)!=="45,3,4")throw 1;
    if(windowSum(-2,7,0,2)!=="30,2,7")throw 2;
    if(windowSum(3,0,0,3)!=="0,3,3")throw 3;
    if(windowSum(1,3,1,0)!=="0,0,")throw 4;
    // An overflow during the endpoint check must take the checked path.
    if(windowSum(2147483645,2147483647,2,1)!=="0,1,2147483647")throw 5;
    "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() >= 3);
    e.eval(
        r#"
    values=[1,2,3]; bound=3;
    if(windowSum(-2,5,0,1)!=="6,1,5")throw 6;
    var count=0;
    Object.defineProperty(values,1,{get:function(){count++;bound=2;return 9}});
    if(windowSum(0,3,0,1)!=="10,1,3" || count!==1)throw 7;
    values=[1,,3];bound=3;
    Object.defineProperty(Array.prototype,1,{value:11,writable:true,configurable:true});
    var observed=windowSum(0,3,0,1);
    delete Array.prototype[1];
    if(observed!=="15,1,3")throw 8;
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn preserve_sequential_dependencies_and_negative_zero() {
    let mut e = engine();
    e.eval(
        r#"
    function prefix(a,n,m){
        var i,j,w,x,y,z;
        for(i=0;i<n;i++){
            w=0;x=0;y=0;z=0;
            for(j=0;j<m;j++){
                w+=a[j*4];x+=w+a[j*4+1];y+=x+a[j*4+2];z+=y+a[j*4+3];
            }
        }
        return [w,x,y,z];
    }
    if(prefix([1,2,3,4,5,6,7,8],2,2).join()!=="6,15,28,46")throw 1;
    function negate(a,n,m){
        for(var i=0;i<n;i++)for(var j=0;j<m;j++)a[j]=a[j]*-1;
        return a;
    }
    var a=[0,-0,1.5,Infinity];
    negate(a,3,4);
    if(1/a[0]!==-Infinity || 1/a[1]!==Infinity || a[2]!==-1.5 || a[3]!==-Infinity)throw 2;
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn integer_inputs_and_counters_in_double_expressions() {
    let mut e = engine();
    e.eval(
        r#"
    function weighted(a,n,m) {
        var i,j,sum=0;
        for(i=0;i<n;i++)for(j=0;j<m;j++)sum+=a[i*m+j]*j/m;
        return sum;
    }
    if(weighted([3.5,2,1,5],2,2)!==3.5)throw 1;
    "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() > 0);
}

#[test]
fn strided_reads_on_interior_and_boundary_paths() {
    let mut e = engine();
    e.eval(
        r#"
    function rows(a,n,width,offset){
        var total=0;
        for(var y=0;y<n;y++){
            for(var x=0;x<width;x++){
                if(x+offset<0 || x+offset>=width)continue;
                total+=a[(width-1-x-offset)*2]+a[(width-1-x-offset)*2+1];
            }
        }
        return total;
    }
    var values=[1,2,3,4,5,6];
    if(rows(values,2,3,0)!==42)throw 1;
    if(rows(values,2,3,-1)!==36)throw 2;
    if(rows(values,2,3,1)!==20)throw 3;
    if(rows(values,2,0,0)!==0)throw 4;
    "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() > 0);
}

#[test]
fn ordered_reductions_keep_rounding_bounds_and_dynamic_rows() {
    let source = r#"
    function project(rows,vec,out,n,m) {
        for(var i=0;i<n;++i){
            var total=0;
            for(var j=0;j<m;++j)total+=rows[i][j]*vec[j];
            out[i]=total;
        }
        return [i,j,total,out.join()].join('|');
    }
    function energy(a,out,n,m) {
        for(var i=0;i<n;++i){
            var total=0;
            for(var j=0;j<m;++j)total+=a[i*m+j]*a[i*m+j];
            out[i]=total;
        }
        return [i,j,total,out.join()].join('|');
    }
    var a=[],v=[],rows=[],out=[],log=[];
    for(var i=0;i<5;i++)v.push(1);
    for(var i=0;i<25;i++){
        var row=[];
        for(var k of [1e30,i,-1e30,2,7]){row.push(k);a.push(k);}
        rows.push(row);
        out.push(-1);
    }
    for(var n of [5,4,3,2,1,0,6]){
        log.push(project(rows,v,out,25,n),energy(a,out,25,n));
    }
    rows[17]=rows[0];
    rows[0][3]=13;
    a[6]=-0;
    log.push(project(rows,v,out,25,5),energy(a,out,25,5));
    rows[18]=out;
    log.push(project(rows,v,out,25,5));
    delete a[7];
    var hits=0;
    Object.defineProperty(a,8,{get:function(){++hits;return 3;}});
    log.push(energy(a,out,25,5),hits);
    log.join(';')
    "#;
    let run = |tier| {
        let mut e = engine();
        e.set_tier(tier);
        match e.eval(source, false).unwrap() {
            crate::Completion::Value(v) => v,
            crate::Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    };
    let expected = run(Tier::Interp);
    assert_eq!(run(Tier::Jit), expected);
}
