use crate::{CoreError, Result};
use rquickjs::{Context, Function, Module, Runtime, TypedArray};
use std::time::{Duration, Instant};

const HEAP_LIMIT: usize = 4 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_millis(50);

/// Only load a module after approval. This checks the export without feeding it any traffic.
pub(crate) fn validate(source: &str) -> Result<()> {
    with_script(source, |_| Ok(()))
}

/// Runs once per UDP session on a blocking worker. Only the decision crosses
/// back into Rust. No interpreter state or packet mutations survive this call.
pub(crate) fn accept(source: &str, channel: &str, packet: &[u8]) -> Result<bool> {
    with_script(source, |check| {
        let bytes = TypedArray::new_copy(check.ctx().clone(), packet)?;
        check.call((bytes, channel))
    })
}

fn with_script<T>(
    source: &str,
    run: impl FnOnce(Function<'_>) -> rquickjs::Result<T>,
) -> Result<T> {
    let deadline = Instant::now() + TIME_LIMIT;
    let execute = || {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(HEAP_LIMIT);
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
        // Standard ECMAScript only. No module loader or native functions.
        Context::full(&runtime)?.with(|ctx| {
            let (module, ready) = Module::declare(ctx, "adapter.js", source)?.eval()?;
            ready.result::<()>().ok_or(rquickjs::Error::WouldBlock)??;
            run(module.get("default")?)
        })
    };
    let outcome = execute();
    if Instant::now() >= deadline {
        return Err(CoreError::new(
            "ADAPTER_SCRIPT_TIMEOUT",
            "Adapter script timed out",
        ));
    }
    outcome.map_err(|err| {
        let message = match err {
            rquickjs::Error::FromJs { .. } | rquickjs::Error::WouldBlock => {
                "The adapter script must export a synchronous function that returns a boolean as its default export"
            }
            _ => "Adapter script failed. Check the script and its memory use",
        };
        CoreError::new("ADAPTER_SCRIPT", message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_packet_runs_in_a_bounded_isolated_context() {
        let source = r#"export default (packet, channel) => {
            if (channel !== 'osc' || packet[0] !== 47 || globalThis.fetch || globalThis.process) return false;
            packet[0] = 0;
            return true;
        }"#;
        let packet = b"/status\0,\0\0\0";
        assert!(accept(source, "osc", packet).unwrap());
        assert!(!accept(source, "osc", b"").unwrap());
        assert!(validate("export default 1").is_err());
        assert!(validate("import 'node:fs'; export default () => true").is_err());
        assert!(
            accept(
                "export default () => !!new ArrayBuffer(8 << 20)",
                "osc",
                packet
            )
            .is_err()
        );
        assert_eq!(
            accept("export default () => { for (;;) {} }", "osc", packet)
                .unwrap_err()
                .code,
            "ADAPTER_SCRIPT_TIMEOUT"
        );
    }
}
