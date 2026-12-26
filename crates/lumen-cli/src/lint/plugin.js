// The plugin realm persists across files. Each rule receives a fresh context.
const registry = new Map();
const configured = [];
let settings;
function register(namespace, spec, alias) {
  const plugin = namespace.default || namespace;
  let name = alias || (plugin.meta && plugin.meta.name) || spec;
  if (!alias) name = name.replace(/^eslint-plugin-/, "").replace("/eslint-plugin-", "/").replace(/\/eslint-plugin$/, "");
  if (!plugin.rules || registry.has(name)) throw new Error("Invalid or duplicate plugin " + name);
  registry.set(name, plugin);
}
function configure(rules, options) {
  settings = options;
  for (const [id, level, args] of rules) {
    const slash = id.lastIndexOf("/");
    const plugin = registry.get(id.slice(0, slash));
    const rule = plugin && plugin.rules[id.slice(slash + 1)];
    if (!rule || typeof rule.create !== "function" && typeof rule.createOnce !== "function") throw new Error("Unknown or unsupported plugin rule " + id);
    configured.push({ id, rule, level, args });
  }
}
const supported = new Set("Program Identifier JSXIdentifier Literal ThisExpression CallExpression NewExpression MemberExpression VariableDeclaration VariableDeclarator DebuggerStatement ImportDeclaration ImportSpecifier ImportDefaultSpecifier ImportNamespaceSpecifier *".split(" "));
const keywords = new Set("as async await break case catch class const continue debugger default delete do else export extends false finally for function if import in instanceof let new null of return static super switch this throw true try typeof var void while with yield".split(" "));
const fixer = {
  replaceTextRange(range, text) { return {range, text}; },
  replaceText(node, text) { return {range:node.range, text}; },
  removeRange(range) { return {range, text:""}; },
  remove(node) { return {range:node.range, text:""}; },
  insertTextBeforeRange(range, text) { return {range:[range[0],range[0]],text}; },
  insertTextAfterRange(range, text) { return {range:[range[1],range[1]],text}; },
  insertTextBefore(node, text) { return fixer.insertTextBeforeRange(node.range,text); },
  insertTextAfter(node, text) { return fixer.insertTextAfterRange(node.range,text); }
};
const selectorCache = new Map();
function selector(input) {
  let cached = selectorCache.get(input);
  if (!cached) {
    cached = compileSelector(input);
    selectorCache.set(input,cached);
  }
  return cached;
}
function compileSelector(input) {
  const match = /^([A-Za-z]+|\*)(?:\[([\w.]+)(?:=(?:"([^"]*)"|'([^']*)'|([\w]+)))?\])?(:exit)?$/.exec(input.trim());
  if (!match) throw new Error("Unsupported lint selector " + input);
  const [, type, prop, dbl, single, word, exit] = match;
  const expected = dbl ?? single ?? word;
  return {type, exit:!!exit, test(node) {
    if (!prop) return true;
    let v=node;
    for (const part of prop.split(".")) v=v==null ? undefined : v[part];
    return expected===undefined ? v!=null : String(v)===expected;
  }};
}
export function lintFile(text,filename,packed,commentRanges) {
  const offsets = [0];
  if (/[\r\u2028\u2029]/.test(text)) {
    const re=/\r\n|[\n\r\u2028\u2029]/g;
    while(re.exec(text)) offsets.push(re.lastIndex);
  } else {
    for(let i=text.indexOf("\n");i!==-1;i=text.indexOf("\n",i+1)) offsets.push(i+1);
  }
  function position(n) {
    let a=0, b=offsets.length;
    while (a+1<b) {
      const m=(a+b)>>1;
      if (offsets[m]<=n) a=m;
      else b=m;
    }
    return {line:a+1,column:n-offsets[a]};
  }
  function node(type,start,end,props) {
    const n={type,start,end,range:[start,end],loc:{start:position(start),end:position(end)}};
    if (props) Object.assign(n,props);
    return n;
  }
  const tokens=JSON.parse(packed);
  const names=tokens.map(t=>text.slice(t[0],t[1]));
  const root=node("Program",0,text.length,{sourceType:"module",body:[]});
  const comments=JSON.parse(commentRanges).map(([start,end])=>{
    const block=text[start+1]==="*";
    return node(block?"Block":"Line",start,end,{value:text.slice(start+2,block?end-2:end)});
  });
  root.comments=comments;
  const all=[];
  const tokenNodes=[];
  for (let i=0;i<tokens.length;i++) {
    const [start,end,pair,k]=tokens[i], raw=names[i];
    let type = ["Identifier","Numeric","String","RegularExpression","Punctuator","JSXIdentifier","JSXText"][k];
    if (k===0 && keywords.has(raw)) type="Keyword";
    tokenNodes.push(node(type,start,end,{value:raw}));
  }
  const isName=i=>tokens[i]&&tokens[i][3]===0;
  const leaves=new Map();
  function leaf(i) {
    if (leaves.has(i)) return leaves.get(i);
    const tok=tokenNodes[i];
    if (!tok) return null;
    const raw=tok.value;
    let n;
    if (raw==="this") n=node("ThisExpression",tok.start,tok.end,{});
    else if (tok.type==="Identifier" || tok.type==="JSXIdentifier" ||
      (isName(i) && (names[i-1]==="." || names[i-1]==="?."))) {
      n=node(tok.type==="JSXIdentifier"?"JSXIdentifier":"Identifier",tok.start,tok.end,{name:raw});
    } else if (tok.type==="String" || tok.type==="Numeric" || raw==="true" || raw==="false" || raw==="null") {
      const value=tok.type==="String" ? raw.slice(1,-1) : tok.type==="Numeric" ? Number(raw) : raw==="null"?null:raw==="true";
      n=node("Literal",tok.start,tok.end,{raw,value});
    }
    if (n) leaves.set(i,n);
    return n;
  }
  const roots=[];
  const expressions=new Map();
  function add(n) { roots.push(n); return n; }
  for (let i=0;i<tokens.length;i++) {
    const s=names[i],start=tokens[i][0];
    if (s==="import" && names[i+1]!=="(" && names[i+1]!=="." && names[i-1]!==".") {
      let j=i+1;
      const importKind=names[j]==="type"&&names[j+1]!=="from"?"type":"value";
      if (importKind==="type") j++;
      const specifiers=[];
      if (isName(j)) {
        const local=leaf(j);
        specifiers.push(add(node("ImportDefaultSpecifier",tokens[j][0],tokens[j][1],{local})));
        j++;
        if (names[j]===",") j++;
      }
      if (names[j]==="*" && names[j+1]==="as" && isName(j+2)) {
        specifiers.push(add(node("ImportNamespaceSpecifier",tokens[j][0],tokens[j+2][1],{local:leaf(j+2)})));
        j+=3;
      } else if (names[j]==="{") {
        const end=tokens[j][2];
        j++;
        while (j<end) {
          const start=tokens[j][0];
          const typeOnly=names[j]==="type" && isName(j+1) && names[j+1]!=="as";
          if (typeOnly) j++;
          const imported=leaf(j++);
          let local=imported;
          if (names[j]==="as") {local=leaf(j+1); j+=2;}
          if (local) specifiers.push(add(node("ImportSpecifier",start,local.end,{imported,local,importKind:typeOnly?"type":"value"})));
          if (names[j]===",") j++;
        }
        j=end+1;
      }
      if (names[j]==="from") j++;
      if (tokens[j]&&tokens[j][3]===2) {
        const source=leaf(j);
        const end=names[j+1]===";"?tokens[j+1][1]:source.end;
        add(node("ImportDeclaration",start,end,{source,specifiers,importKind,attributes:[]}));
      }
    }
    if ((s==="." || s==="?.") && i>0 && isName(i+1)) {
      const object=expressions.get(i-1)||leaf(i-1);
      const property=leaf(i+1);
      if (object && property) {
        const member=add(node("MemberExpression",object.start,property.end,{object,property,computed:false,optional:s==="?."}));
        expressions.set(i+1,member);
      }
    }
    if (s==="debugger" && names[i-1]!==".") {
      add(node("DebuggerStatement",start,tokens[i+(names[i+1]===";"?1:0)][1],{}));
    }
    if (["var","const","let"].includes(s) && isName(i+1)) {
      let j=i+2;
      while (j<tokens.length && ![";",")","}"].includes(names[j])) j=Math.max(tokens[j][2],j)+1;
      const end=names[j]===";"?tokens[j][1]:tokens[j-1][1];
      const id=leaf(i+1);
      const init=names[i+2]==="="?leaf(i+3):null;
      const decl=node("VariableDeclarator",tokens[i+1][0],tokens[j-1][1],{id,init});
      add(node("VariableDeclaration",start,end,{kind:s,declarations:[decl]}));
    }
    if (s==="(" && i>0 && isName(i-1) && !keywords.has(names[i-1]) && names[i-2]!=="function" && names[tokens[i][2]+1]!=="{") {
      const callee=expressions.get(i-1)||leaf(i-1);
      let j=i-2;
      while (j>0 && (names[j]==="." || names[j]==="?.")) j-=2;
      if (!callee) continue;
      const args=[];
      const close=tokens[i][2];
      for (let a=i+1;a<close;a=Math.max(tokens[a][2],a)+1) {
        if ((a===i+1||names[a-1]===",") && leaf(a)) args.push(leaf(a));
      }
      expressions.set(close,add(node(names[j]==="new"?"NewExpression":"CallExpression",names[j]==="new"?tokens[j][0]:callee.start,tokens[close][1],{callee,arguments:args,optional:false})));
    }
    leaf(i);
  }
  // Visit containers before their children, then exit in reverse nesting order.
  for (const n of roots) {
    if (n.type==="VariableDeclaration") all.push(n.declarations[0]);
    all.push(n);
  }
  for (const n of leaves.values()) all.push(n);
  all.sort((a,b)=>a.start-b.start||b.end-a.end);
  const events=[],stack=[root];
  for (const n of all) {
    while (stack.length>1 && (n.start>=stack[stack.length-1].end || n.end>stack[stack.length-1].end)) events.push([stack.pop(),true]);
    const parent=stack[stack.length-1];
    Object.defineProperty(n,"parent",{value:parent,configurable:true});
    if (parent===root) root.body.push(n);
    if (parent.type==="VariableDeclarator" && parent.init && parent.init.start===n.start) parent.init=n;
    if (parent.type==="CallExpression" || parent.type==="NewExpression") {
      const index=parent.arguments.findIndex(arg=>arg.start===n.start);
      if (index!==-1) parent.arguments[index]=n;
    }
    events.push([n,false]); stack.push(n);
  }
  while (stack.length) events.push([stack.pop(),true]);
  const sourceCode={
    ast:root,text,lines:text.split(/\r\n|[\n\r\u2028\u2029]/),
    getText(n,before=0,after=0){return n?text.slice(Math.max(0,n.start-before),n.end+after):text},
    getLines(){return this.lines},
    getAllComments(){return comments},
    getCommentsInside(n){return comments.filter(c=>c.start>=n.start&&c.end<=n.end)},
    getCommentsBefore(n){const token=this.getTokenBefore(n);return comments.filter(c=>c.end<=n.start&&(!token||c.start>=token.end))},
    getCommentsAfter(n){const token=this.getTokenAfter(n);return comments.filter(c=>c.start>=n.end&&(!token||c.end<=token.start))},
    isSpaceBetween(a,b){return /\s/.test(text.slice(a.end,b.start))},
    getLocFromIndex:position,
    getIndexFromLoc(loc){return offsets[loc.line-1]+loc.column},
    getAncestors(n){const p=[];while(n.parent){n=n.parent;p.push(n)}return p.reverse()},
    getTokens(n){return tokenNodes.filter(t=>t.start>=n.start&&t.end<=n.end)},
    getFirstToken(n){return this.getTokens(n)[0]||null},
    getLastToken(n){return this.getTokens(n).at(-1)||null},
    getTokenAfter(n){return tokenNodes.find(t=>t.start>=n.end)||null},
    getTokenBefore(n){for(let i=tokenNodes.length-1;i>=0;i--)if(tokenNodes[i].end<=n.start)return tokenNodes[i];return null}
  };
  root.tokens=tokenNodes;
  const output=[], listeners=new Map(), after=[];
  for (const entry of configured) {
    const {id,rule,level,args}=entry;
    const context={
      id,options:args,settings,filename,physicalFilename:filename,sourceCode,cwd:process.cwd(),
      getSourceCode(){return sourceCode}, getFilename(){return filename},getPhysicalFilename(){return filename},
      report(d){
        const range=d.loc?[sourceCode.getIndexFromLoc(d.loc.start||d.loc),sourceCode.getIndexFromLoc(d.loc.end||d.loc)]:d.node.range;
        let message=d.message || rule.meta?.messages?.[d.messageId];
        if (!message) throw new Error("Missing message for "+id);
        message=message.replace(/\{\{\s*([\w]+)\s*\}\}/g,(whole,k)=>String(d.data?.[k]??whole));
        let fix=d.fix?d.fix(fixer):null;
        if (fix && !fix.range) {
          const list=Array.from(fix).sort((a,b)=>a.range[0]-b.range[0]);
          fix=null;
          for(const part of list) {
            if (!fix) fix={range:part.range.slice(),text:part.text};
            else {
              if (part.range[0]<fix.range[1]) throw new Error("Overlapping edits from "+id);
              fix.text+=text.slice(fix.range[1],part.range[0])+part.text;
              fix.range[1]=part.range[1];
            }
          }
        }
        output.push({rule:id,level,message,range,fix});
      }
    };
    let visitor;
    if (rule.createOnce) {
      if (!entry.visitor) {
        entry.context=context;
        entry.visitor=rule.createOnce(context);
      } else {
        Object.assign(entry.context,context);
      }
      visitor=entry.visitor;
      if (visitor.before && visitor.before()===false) continue;
      if (visitor.after) after.push(visitor);
    } else {
      visitor=rule.create(context);
    }
    for(const key of Object.keys(visitor)) {
      if (key==="before" || key==="after") continue;
      for(const query of key.split(",")) {
        const sel=selector(query);
        if (!supported.has(sel.type)) throw new Error("Unsupported lint visitor "+sel.type+" in "+id);
        const bucket=listeners.get(sel.type)||[];
        bucket.push([sel,visitor[key]]);listeners.set(sel.type,bucket);
      }
    }
  }
  function dispatch(n,exit){
    const specific=listeners.get(n.type);
    if (specific) for (const [sel,fn] of specific) if(sel.exit===exit&&sel.test(n)) fn(n);
    const any=listeners.get("*");
    if (any) for (const [sel,fn] of any) if(sel.exit===exit&&sel.test(n)) fn(n);
  }
  dispatch(root,false);
  for(let i=0;i<events.length;i++)dispatch(events[i][0],events[i][1]);
  for(const visitor of after) visitor.after();
  return JSON.stringify(output);
}
