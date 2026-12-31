use lumen_runtime::{Completion, Runtime};

#[test]
fn node_test_runs_before_each_and_after_each_around_each_test() {
    let source = r#"
        globalThis.__events = [];
        const { test, beforeEach, afterEach } = require('node:test');

        beforeEach(() => globalThis.__events.push('setup'));
        afterEach(() => globalThis.__events.push('cleanup'));

        test('first', () => globalThis.__events.push('body1'));
        test('skipped', { skip: true }, () => globalThis.__events.push('skip'));
        test('failing', () => {
            globalThis.__events.push('body2');
            throw new Error('boom');
        }).catch(() => {});
        test('after-failure', () => globalThis.__events.push('body3'));
    "#;
    let mut rt = Runtime::new();
    if let Completion::Throw { name, message } = rt.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    let check = r#"
        const actual = globalThis.__events.join(',');
        const expected = 'setup,body1,cleanup,setup,body2,cleanup,setup,body3,cleanup';
        if (actual !== expected) {
            throw Error(`expected ${expected}, got ${actual}`);
        }
    "#;
    if let Completion::Throw { name, message } = rt.eval(check).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn node_test_rejected_before_skips_all_tests_and_runs_root_after() {
    let source = r#"
        globalThis.__events = [];
        const { test, before, after, beforeEach, afterEach } = require('node:test');

        before(() => {
            globalThis.__events.push('before');
            throw new Error('setup failed');
        });
        beforeEach(() => globalThis.__events.push('beforeEach'));
        afterEach(() => globalThis.__events.push('afterEach'));
        after(() => globalThis.__events.push('after'));

        const t1 = test('first', () => globalThis.__events.push('body1')).catch(() => 'rejected1');
        const t2 = test('second', () => globalThis.__events.push('body2')).catch(() => 'rejected2');
        Promise.all([t1, t2]).then(o => { globalThis.__outcomeText = o.join(','); });
    "#;
    let mut rt = Runtime::new();
    if let Completion::Throw { name, message } = rt.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    let check = r#"
        const actual = globalThis.__events.join(',');
        const expected = 'before,after';
        if (actual !== expected) {
            throw Error(`expected ${expected}, got ${actual}`);
        }
        if (globalThis.__outcomeText !== 'rejected1,rejected2') {
            throw Error(`unexpected outcomes: ${globalThis.__outcomeText}`);
        }
    "#;
    if let Completion::Throw { name, message } = rt.eval(check).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn node_test_after_each_error_rejects_test_and_continues_cleanup() {
    let source = r#"
        globalThis.__events = [];
        const { test, afterEach } = require('node:test');

        afterEach((t) => {
            globalThis.__events.push(`cleanup1:${t.name}`);
            if (t.name === 'first') {
                throw new Error('afterEach boom');
            }
        });
        afterEach((t) => {
            globalThis.__events.push(`cleanup2:${t.name}`);
        });

        const t1 = test('first', () => {
            globalThis.__events.push('body1');
        }).then(
            () => 'fulfilled',
            (e) => `rejected:${e.message}`,
        );
        const t2 = test('second', () => {
            globalThis.__events.push('body2');
            return 'ok2';
        });
        Promise.all([t1, t2]).then((o) => { globalThis.__outcomeText = o.join('|'); });
    "#;
    let mut rt = Runtime::new();
    if let Completion::Throw { name, message } = rt.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    let check = r#"
        const expectedEvents = 'body1,cleanup1:first,cleanup2:first,body2,cleanup1:second,cleanup2:second';
        const actualEvents = globalThis.__events.join(',');
        if (actualEvents !== expectedEvents) {
            throw Error(`expected ${expectedEvents}, got ${actualEvents}`);
        }
        if (globalThis.__outcomeText !== 'rejected:afterEach boom|ok2') {
            throw Error(`unexpected outcomes: ${globalThis.__outcomeText}`);
        }
    "#;
    if let Completion::Throw { name, message } = rt.eval(check).unwrap() {
        panic!("{name}: {message}");
    }
}
