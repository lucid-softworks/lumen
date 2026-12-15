// Classic script. Check identity and accumulated state across two listeners.
(function () {
  function deliver(event, id, amount) {
    this.total += event.value * amount + id;
  }

  function audit(event, id, amount) {
    this.seen += (id + amount) & 7;
    return event;
  }

  function dispatch() {
    deliver.apply(this, arguments);
    return audit.apply(this, arguments);
  }

  var groups = [
    { total: 0, seen: 0, dispatch: dispatch },
    { seen: 0, total: 0, dispatch: dispatch }
  ];
  var inputs = [{ value: 3 }, { value: -4, key: 2 }, { value: 6 }];
  var rounds = 100000, begin = Date.now();
  for (var i = 0; i < rounds; i++) {
    var e = inputs[i % 3], res = groups[i & 1].dispatch(e, i % 53, (i % 9) - 4);
    if (e !== res) throw new Error("identity");
  }
  console.log("dispatch", Date.now() - begin,
    groups[0].total + groups[1].total + groups[0].seen + groups[1].seen);
})();
