{
    const routeAsyncError = globalThis.__lumenRouteAsyncError;
    const routeAsyncRejection = globalThis.__lumenRouteAsyncRejection;
    delete globalThis.__lumenRouteAsyncError;
    delete globalThis.__lumenRouteAsyncRejection;
    globalThis.onerror = null;
    globalThis.onunhandledrejection = null;
    globalThis.__lumen_fire_error = function (error) {
        if (routeAsyncError(error)) return true;
        const h = globalThis.onerror;
        if (typeof h !== 'function') return false;
        let message = '';
        try {
            message =
                error instanceof Error
                    ? `Uncaught ${error.name}: ${error.message}`
                    : `Uncaught ${String(error)}`;
        } catch {}
        try {
            return h.call(globalThis, message, '', 0, 0, error) === true;
        } catch {
            return false;
        }
    };
    {
        const ErrorClass = Error;
        const stringify = String;
        const isError = ErrorClass.isError;
        const hasOwn = Object.hasOwn;
        function suppressedWebRejection(promise, reason) {
            const h = globalThis.onunhandledrejection;
            if (typeof h !== 'function') return false;
            let prevented = false;
            const event = {
                type: 'unhandledrejection',
                promise,
                reason,
                cancelable: true,
                preventDefault() { prevented = true; },
                get defaultPrevented() { return prevented; },
            };
            try {
                h.call(globalThis, event);
            } catch {}
            return prevented;
        }
        function emitNodeException(proc, error, origin) {
            proc.emit('uncaughtExceptionMonitor', error, origin);
            return proc.emit('uncaughtException', error, origin);
        }
        const fireWebError = globalThis.__lumen_fire_error;
        globalThis.__lumen_fire_error = function (error, proc) {
            if (fireWebError(error)) return true;
            return proc ? emitNodeException(proc, error, "uncaughtException") : false;
        };
        globalThis.__lumen_fire_rejection = function (promise, reason, proc) {
            if (routeAsyncRejection(promise, reason)) return true;
            if (suppressedWebRejection(promise, reason)) return true;
            if (!proc) return false;
            try {
                if (proc.emit('unhandledRejection', reason, promise)) return true;
            } catch (listenerError) {
                if (emitNodeException(proc, listenerError, 'uncaughtException')) return true;
                // Rethrow so a thrown true cannot look like the handled result.
                throw listenerError;
            }
            let err = reason;
            if (!isError(reason) &&
                !(reason !== null && typeof reason === 'object' && hasOwn(reason, 'stack'))) {
                const detail = reason !== null && (typeof reason === 'object' || typeof reason === 'function')
                    ? typeof reason : stringify(reason);
                err = new ErrorClass('Unhandled promise rejection: ' + detail);
                err.name = 'UnhandledPromiseRejection';
                err.code = 'ERR_UNHANDLED_REJECTION';
            }
            return emitNodeException(proc, err, 'unhandledRejection') ? true : err;
        };
    }
    {
        const fire = globalThis.__lumen_fire_error;
        const report = console.__reportUncaught;
        delete console.__reportUncaught;
        globalThis.reportError = function reportError(e) {
            if (arguments.length === 0)
                throw new TypeError('reportError requires at least 1 argument');
            if (!fire(e)) report(e);
        };
    }
}
