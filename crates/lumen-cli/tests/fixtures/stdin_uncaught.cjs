process.stdin.once("data", () => {});
setImmediate(() => console.log("late"));
throw new Error("stdin-uncaught-fixture");
