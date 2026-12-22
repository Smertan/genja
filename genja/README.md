# Genja

Genja is a plugin-based Rust framework for executing tasks across multiple
hosts. It combines inventory management, host filtering, hierarchical task
execution, dynamic plugin loading, and structured result tracking behind the
`Genja` runtime.

Use this crate as the main entry point for building and running Genja
automation workflows.

## Features

- Build a runtime from explicit inventory or settings files
- Filter hosts by fields or nested data before execution
- Run single tasks or ordered task lists across selected hosts
- Execute hierarchical task trees with bounded recursion depth
- Load Genja-compatible inventory, runner, connection, and processor plugins
- Track per-host task outcomes plus execution metadata, nested sub-task results,
  summaries, timing, and status

## Installation

```toml
[dependencies]
genja = "0.5.0"
```

The `genja` crate re-exports the common task authoring pieces so most users do
not need to depend on `genja-core`, `genja-core-derive`, or `async-trait`
directly.

## Optional CLI Support

The optional `genja-cli` feature exposes the CLI library through `genja::cli`.
It is disabled by default and available from v0.5.0. Enable it with:

```bash
cargo add genja@0.5.0 --features genja-cli
```

Provide a project-specific binary entry point that links your task crate:

```rust
use my_project_tasks as _;

fn main() -> std::process::ExitCode {
    genja::cli::run_main()
}
```

Replace `my_project_tasks` with your own task crate and add it as a dependency.
If your tasks live in the binary crate, declare their modules there instead.
Use a project-specific executable name, such as `my_project_cli`, then run
`my_project_cli task list` to discover its linked tasks.

Enabling the feature makes library code available; it does not install the
generic `genja` executable. End users only need your project-built executable.
A direct `genja-cli` dependency remains supported for dedicated CLI wrappers.
See the [CLI guide](../docs/cli.md) for both setups, checkout-based dependencies,
and deployment instructions.

The optional `genja-tui` feature enables a basic terminal task browser screen
through `genja::cli::tui`. It includes CLI support and is disabled by default.
Browser state, descriptor loading, event handling, and task table rendering are
available, along with a full-screen runner. Project-local TUI binaries can call
`genja::cli::tui::run_main()` after linking their task crate. Project-local CLI
binaries using `genja::cli::run_main()` also expose the `tui` command when this
feature is enabled. Press `q` or Escape to exit. See the
[Terminal UI guide](../docs/tui.md) for the binary pattern and dependency setup.

## Quick Start

```rust
use genja::Genja;
use genja::genja_core::Settings;
use genja::genja_core::inventory::{
    BaseBuilderHost, // brings Host::builder() into scope
    Host,
    Hosts,
    Inventory,
};

let mut hosts = Hosts::new();
hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());

let inventory = Inventory::builder().hosts(hosts).build();

let genja = Genja::builder(inventory)
    .with_settings(Settings::default())
    .build()?;

assert_eq!(genja.host_ids().len(), 1);
# Ok::<(), Box<dyn std::error::Error>>(())
```

### Note

`Host::builder()` is provided by the `BaseBuilderHost` trait, so the trait must
be imported anywhere you use the builder helper.

## Async Inventory Loading

Rust inventory plugins can be synchronous (`PluginInventory`) or asynchronous
(`AsyncPluginInventory`).

When the inventory plugin is discovered from the runtime plugin directory and
selected by `settings.yaml`, use `Genja::from_settings_file_async(...)` for the
async path. For programmatic settings, use `Genja::from_settings_async(...)`.
Async constructors are strict: the selected inventory plugin must implement
`AsyncPluginInventory`. Use `Genja::from_settings_file(...)` or
`Genja::from_settings(...)` for sync-only inventory plugins such as
`FileInventoryPlugin`.

```rust
use genja::Genja;
use genja::async_trait;
use genja::genja_core::Settings;
use genja::genja_core::inventory::{
    BaseBuilderHost, // brings Host::builder() into scope
    Host,
    Hosts,
    Inventory,
};
use genja::genja_plugin_manager::plugin_types::{AsyncPluginInventory, Plugin};
use genja::genja_plugin_manager::PluginManager;

#[derive(Debug)]
struct ApiInventoryPlugin;

impl Plugin for ApiInventoryPlugin {
    fn name(&self) -> String {
        "api_inventory".to_string()
    }
}

#[async_trait]
impl AsyncPluginInventory for ApiInventoryPlugin {
    async fn load_async(
        &self,
        _settings: &Settings,
        _plugins: &PluginManager,
    ) -> Result<Inventory, genja::genja_core::InventoryLoadError> {
        let mut hosts = Hosts::new();
        hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());
        Ok(Inventory::builder().hosts(hosts).build())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Assumes `api_inventory` is available through runtime plugin discovery.
    let settings = Settings::builder()
        .inventory(
            genja::genja_core::settings::InventoryConfig::builder()
                .plugin("api_inventory")
                .build(),
        )
        .build();

    let genja = Genja::from_settings_async(settings).await?;

    assert_eq!(genja.host_ids().len(), 1);
    Ok(())
}
```

## Running A Task

Rust task metadata and execution are generated from `#[genja_task(...)]`.

```rust
use genja::Genja;
use genja::genja_task;
use genja::genja_core::inventory::{
    BaseBuilderHost, // brings Host::builder() into scope
    Host,
    Hosts,
    Inventory,
};
use genja::genja_core::task::{HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess};

struct CheckConfig;

#[genja_task(name = "check_config", supports_dry_run = true)]
impl CheckConfig {
    async fn start_async(
        &self,
        _host: &Host,
        _context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        Ok(HostTaskResult::passed(
            TaskSuccess::new().with_summary("configuration checked"),
        ))
    }

    async fn dry_run_async(
        &self,
        _host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        assert!(context.dry_run());
        Ok(HostTaskResult::passed(
            TaskSuccess::new()
                .with_changed(false)
                .with_summary("configuration would be checked"),
        ))
    }
}

let mut hosts = Hosts::new();
hosts.add_host("router1", Host::builder().hostname("10.0.0.1").build());

let inventory = Inventory::builder().hosts(hosts).build();
let genja = Genja::builder(inventory).build()?;

let run = genja.run_task(CheckConfig, 1)?;
let results = &run.task_results()[0];
println!("cleanup: {:?}", run.cleanup_summary());

let host_result = results.host_result("router1").unwrap();
assert!(host_result.is_passed());
assert_eq!(host_result.status(), "passed");
assert_eq!(host_result.execution_metadata().attempts(), 1);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Tasks that declare dry-run support can be previewed with explicit runtime
options:

```rust
use genja::TaskRunOptions;

let run = genja.run_task_with_options(
    CheckConfig,
    TaskRunOptions::new(1).with_dry_run(true),
)?;
let results = &run.task_results()[0];

assert!(results.host_result("router1").unwrap().execution_metadata().dry_run());
# Ok::<(), Box<dyn std::error::Error>>(())
```

Tasks may also declare idempotency checks with `IdempotencyMode::Check` or
`IdempotencyMode::CheckAndVerify`. When a pre-check reports convergence, Genja
records a passed host result with `changed=false` and does not invoke the normal
task entrypoint. `CheckAndVerify` reruns the same check after a passed
application result and records a validation failure if the host is still not
converged.

Tasks that change management access can opt into post-change session
verification. Genja closes and replaces the declared connection after a passed,
changed result and confirms that a new authenticated session can be established:

```rust
#[genja_task(
    name = "replace_management_acl",
    connection_plugin_name = "ssh",
    session_verification(
        max_attempts = 3,
        delay_ms = 5000
    )
)]
impl ReplaceManagementAcl {
    // task methods
}
```

Session verification is separate from retries and idempotency. When combined
with `IdempotencyMode::CheckAndVerify`, the post-check runs through the
replacement session.

For async Rust applications, use `run_task_async(...)` instead of `run_task(...)`:

```rust
use genja::Genja;

#[tokio::main]
async fn main() -> Result<(), genja::GenjaError> {
    let genja = Genja::from_settings_file("settings.yaml")?;
    let run = genja.run_task_async(CheckConfig, 1).await?;
    let results = &run.task_results()[0];

    assert!(results.host_result("router1").unwrap().is_passed());
    println!("cleanup: {:?}", run.cleanup_summary());
    Ok(())
}
```

The sync wrappers `run_task(...)` and `run_tasks(...)` return an error when
called from an active Tokio runtime. Use `run_task_async(...)` and
`run_tasks_async(...)` in async contexts.

Each invocation returns `RunResults` with ordered task trees and one immutable
cleanup report. Keep this wrapper to inspect `cleanup_summary()` and
`cleanup_details()`; `into_task_results()` consumes it and discards the cleanup
report. On `GenjaError::Run(error)`, inspect the same wrapper through
`error.results()`.

Managed connections are reused within an invocation and close at its end by
default. Idle expiry and an idle count limit are disabled by default; optional
cross-run retention requires a positive idle timeout and a persistent supported
Tokio runtime. Use `shutdown()` or `shutdown_async().await` to stop shared
admission and observe pending work. See the
[connection guide](../docs/connection.md#managed-connection-lifecycle) for
retention settings, cleanup failures, and application-owned interrupt handling.

## Related Crates

- `genja-core`: core inventory, settings, task, connection, and result types
- `genja-core-derive`: derive macros for task metadata and sub-task discovery
- `genja-plugin-manager`: dynamic plugin loading and build support

## Examples

Examples are included with the crate source and repository. Adding `genja` to an
application with `cargo add genja` does not copy these examples into that
application; clone the repository to run them.

- Repository: <https://github.com/Smertan/genja>
- Runnable crate examples: `genja/examples/`
- Shared example inventory: `genja/examples/inventory/hosts.json`
- Shared example settings: `genja/examples/settings.yaml`
- YAML inventory variant: `genja/examples/inventory/hosts.yaml`
- Sample configuration: `examples/`

Run a crate example from a repository checkout:

The command below uses the repository default branch. For release-specific
examples, check out the matching version tag, such as `rs-v0.5.0`.

```bash
git clone https://github.com/Smertan/genja.git
cd genja
cargo run -p genja --example run_task
cargo run -p genja --example async_inventory_plugin
```

## License

Genja is licensed under MPL-2.0.
