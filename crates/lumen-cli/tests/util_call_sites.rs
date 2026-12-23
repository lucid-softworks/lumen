use std::process::Command;

#[test]
fn util_call_sites_capture_callers_with_both_overloads() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli")).args(["-e", r#"
      const { getCallSites, getCallSite } = require("node:util");
      Error.stackTraceLimit = 0;
      Error.prepareStackTrace = () => { throw Error("formatter"); };
      if (!getCallSites().length || !getCallSites({sourceMap:false}).length) throw Error("top level");
      function inner() {
        const frames = getCallSites(2, {sourceMap:false});
        if (frames.length !== 2 || frames[0].functionName !== "inner" || frames[1].functionName !== "outer")
          throw Error("order");
        if (Object.getPrototypeOf(frames[0]) !== null || getCallSite(1).length !== 1) throw Error("shape");
      }
      function outer() { inner(); }
      outer();
      for (const [arg, code] of [[0,"ERR_OUT_OF_RANGE"], [201,"ERR_OUT_OF_RANGE"],
          [{sourceMap:1},"ERR_INVALID_ARG_TYPE"], ["2","ERR_INVALID_ARG_TYPE"]]) {
        try { getCallSites(arg); throw Error("accepted"); } catch (e) { if (e.code !== code) throw e; }
      }
      console.log("ok");
    "#]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"ok\n");
}
