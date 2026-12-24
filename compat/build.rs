use std::{env, fs, path::PathBuf};
use ts_gen_wasm_bindgen::{generate_from_ir, ExternalMap, GenerateOptions, PromiseReturns};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Direct Cargo invocations use the pinned suite. An external runner
    // supplies its own app, which can change without the SDK changing.
    println!("cargo:rerun-if-env-changed=WORKERS_COMPAT_APP");
    let app = env::var_os("WORKERS_COMPAT_APP")
        .map(PathBuf::from)
        .unwrap_or_else(|| "../node_modules/@cloudflare/workers-compat/app".into());
    let env_dts = app.join("env.d.ts");
    let app_dts = app.join("app.d.ts");
    println!("cargo:rerun-if-changed={}", env_dts.display());
    println!("cargo:rerun-if-changed={}", app_dts.display());
    let (module, context) = ts_gen::parse(&[env_dts, app_dts], None)?;
    let lowered = ts_gen::lower::lower(&module, &context);
    let options = GenerateOptions::new()
        .experimental_generic_mono(true)
        .promise_returns(PromiseReturns::Promise)
        .fallible(true)
        .error_type("worker::Error");
    let (source, diagnostics) = generate_from_ir(lowered.ir, None, externals, &options)?;
    diagnostics.emit();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("env.rs"), source)?;
    Ok(())
}

fn externals(map: &mut ExternalMap) {
    map.add_mapping("KVNamespace=::worker::KvNamespace");
    map.add_mapping("HTMLRewriter=::worker::HtmlRewriter");
    for name in [
        "Queue",
        "Fetcher",
        "DurableObjectNamespace",
        "DurableObjectStub",
        "DurableObjectClass",
        "DurableObjectState",
        "DurableObjectFacets",
        "ExecutionContext",
        "Socket",
        "Element",
        "Text",
        "SecretsStoreSecret",
        "AnalyticsEngineDataset",
        "RateLimit",
        "SendEmail",
        "D1Database",
        "R2Bucket",
        "Request",
        "Response",
        "ReadableStream",
        "WritableStream",
        "WorkerLoader",
        "Workflow",
        "ScheduledController",
        "MessageBatch",
    ] {
        map.add_mapping(&format!("{name}=::worker::{name}"));
    }
}
