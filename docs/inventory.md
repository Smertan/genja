# Inventory

Inventory defines the hosts Genja can operate on. A runtime can load inventory
from files through the built-in file inventory plugin, or receive inventory
directly from Rust or Python code.

## File Inventory

The built-in inventory plugin is named `FileInventoryPlugin`. This is the
default inventory loader and it supports both JSON and YAML files. Configure it
in settings and point it at an inventory file:

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
```

Supported file extensions are `.json`, `.yaml`, and `.yml`.

Use a JSON file by changing the path extension:

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.json
```

Hosts, groups, and defaults can be split across three files:

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
    groups_file: ./groups.yaml
    defaults_file: ./defaults.yaml
```

## Hosts

Hosts files are maps keyed by host ID. The map key becomes the Genja host name.

```yaml
router1:
  hostname: 10.0.0.1
  platform: ios
  groups:
    - core
  data:
    site:
      name: core
      role: edge

router2:
  hostname: 10.0.0.2
  platform: nxos
  groups:
    - edge
  data:
    site:
      name: branch
      role: access
```

The same inventory can be written as JSON:

```json
{
  "router1": {
    "hostname": "10.0.0.1",
    "platform": "ios",
    "groups": ["core"],
    "data": {
      "site": {
        "name": "core",
        "role": "edge"
      }
    }
  },
  "router2": {
    "hostname": "10.0.0.2",
    "platform": "nxos",
    "groups": ["edge"],
    "data": {
      "site": {
        "name": "branch",
        "role": "access"
      }
    }
  }
}
```

## Host Fields

Hosts support these fields:

- `hostname` (string | null)
- `port` (number | null)
- `username` (string | null)
- `password` (string | null)
- `platform` (string | null)
- `groups` (list of strings | null)
- `data` (object | null)
- `connection_options` (map of string to object | null)

Unknown host fields are rejected so misspelled inventory keys fail early.

## Resolved Hosts

During execution, Genja resolves a host by applying inventory layers in this
order:

1. defaults
2. groups, in the order listed on the host
3. host fields

Scalar fields such as `hostname`, `port`, `username`, `password`, and
`platform` use the latest non-null value. Object-shaped `data` values are
merged recursively, and later keys override earlier keys. Non-object `data`
values replace the previous value.

For example:

```yaml
# defaults.yaml
username: automation
port: 22
data:
  environment: lab
  collection:
    retries: 2
```

```yaml
# groups.yaml
core:
  platform: ios
  data:
    site:
      type: core
    collection:
      retries: 3

ssh_users:
  username: netops
```

```yaml
# hosts.yaml
router1:
  hostname: 10.0.0.1
  groups:
    - core
    - ssh_users
  data:
    site:
      name: dc1
```

`router1` resolves with `username: netops`, `port: 22`, `platform: ios`, and
merged `data` containing both `environment: lab` and the nested `site` and
`collection` values.

## Groups

Groups provide shared values for hosts. A host joins groups with the `groups`
field:

```yaml
core:
  username: admin
  platform: ios
  data:
    site_type: core

edge:
  username: admin
  data:
    site_type: edge
```

Configure the groups file in settings:

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
    groups_file: ./groups.yaml
```

Groups support the same fields as hosts.

Groups can also inherit from other groups by setting their own `groups` field.
Parent groups are resolved first, then the child group overrides them.

## Defaults

Defaults provide base values for the inventory:

```yaml
username: admin
port: 22
platform: linux
data:
  retries: 3
```

Configure the defaults file in settings:

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
    groups_file: ./groups.yaml
    defaults_file: ./defaults.yaml
```

Defaults support the same fields as groups, except `groups` and `defaults`.

## Connection Options

Use `connection_options` when one host needs different values for a specific
connection plugin. These options are keyed by connection plugin name:

```yaml
router1:
  hostname: 10.0.0.1
  username: automation
  platform: ios
  connection_options:
    ssh:
      port: 22
    netconf:
      port: 830
      username: netconf-user
      extras:
        strict_host_key_checking: false
```

When a task asks for a connection plugin, Genja resolves the base host values
and then applies `connection_options[plugin_name]` for that plugin. Defaults,
groups, and hosts can all define `connection_options`; host-level values take
the highest precedence.

## Custom Inventory Plugins

Python inventory plugins extend `InventoryPluginBase` and implement
`load(...)`. The loader may return either:

- a host mapping in the same shape accepted by `Genja.from_hosts(...)`
- a full `Inventory` object with `hosts`, `groups`, and `defaults`

### Synchronous Loaders

=== ":fontawesome-brands-rust: Rust"

    Rust inventory plugins implement `PluginInventory`. Unlike Python, the Rust
    `load(...)` hook is synchronous and returns a full `Inventory`.

    ```rust
    use genja::genja_core::inventory::{Host, Hosts, Inventory};
    use genja::genja_core::{InventoryLoadError, Settings};
    use genja::genja_plugin_manager::plugin_types::{Plugin, PluginInventory, Plugins};
    use genja::genja_plugin_manager::PluginManager;

    #[derive(Debug)]
    struct StaticInventoryPlugin;

    impl Plugin for StaticInventoryPlugin {
        fn name(&self) -> String {
            "static_inventory".to_string()
        }
    }

    impl PluginInventory for StaticInventoryPlugin {
        fn load(
            &self,
            _settings: &Settings,
            _plugins: &PluginManager,
        ) -> Result<Inventory, InventoryLoadError> {
            let mut hosts = Hosts::new();
            hosts.add_host(
                "router1",
                Host::builder().hostname("10.0.0.1").platform("ios").build(),
            );
            hosts.add_host(
                "router2",
                Host::builder().hostname("10.0.0.2").platform("nxos").build(),
            );

            Ok(Inventory::builder().hosts(hosts).build())
        }
    }

    let mut plugins = PluginManager::new();
    plugins.register_plugin(Plugins::Inventory(Box::new(StaticInventoryPlugin)));
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja as genja_lib
    from genja import Settings
    from genja.inventory import Host, Inventory, InventoryPluginBase


    class StaticInventoryPlugin(InventoryPluginBase):
        name = "static_inventory"

        def load(
            self,
            settings: Settings,
            plugins: object,
        ) -> Inventory:
            return Inventory(
                hosts={
                    "router1": Host(hostname="10.0.0.1", platform="ios"),
                    "router2": Host(hostname="10.0.0.2", platform="nxos"),
                }
            )


    plugins = genja_lib.PluginManager()
    plugins.register_plugin(StaticInventoryPlugin())
    ```

### Async Loaders

Python and Rust both support async inventory loading. Async runtime construction
is strict: Rust `Genja::from_settings_async(...)` and
`Genja::from_settings_file_async(...)` require the selected inventory plugin to
implement `AsyncPluginInventory`, and Python `Genja.from_settings_async(...)`
or `Genja.from_settings_file_async(...)` requires an async Python inventory
plugin. Use the synchronous constructors for sync-only inventory plugins such as
`FileInventoryPlugin`.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;
    use genja::async_trait;
    use genja::genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};
    use genja::genja_core::{InventoryLoadError, Settings};
    use genja::genja_core::settings::InventoryConfig;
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
        ) -> Result<Inventory, InventoryLoadError> {
            let mut hosts = Hosts::new();
            hosts.add_host(
                "router1",
                Host::builder().hostname("10.0.0.1").platform("ios").build(),
            );
            Ok(Inventory::builder().hosts(hosts).build())
        }
    }

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        // Assumes `api_inventory` is available through runtime plugin discovery.
        let settings = Settings::builder()
            .inventory(InventoryConfig::builder().plugin("api_inventory").build())
            .build();

        let genja = Genja::from_settings_async(settings).await?;

        for host_id in genja.host_ids() {
            println!("{host_id}");
        }

        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"
    Python async inventory loaders use the same base class and
    `Genja.from_settings_async(...)` or `Genja.from_settings_file_async(...)`.
    Pass the plugin manager when loading settings so the runtime can resolve the
    Python plugin by name.

    ```python
    import genja


    class ApiInventoryPlugin(genja.InventoryPluginBase):
        name = "api_inventory"

        async def load(
            self,
            settings: genja.Settings,
            plugins: object,
        ) -> dict[str, dict[str, object]]:
            return {
                "router1": {
                    "hostname": "10.0.0.1",
                    "platform": "ios",
                },
                "router2": {
                    "hostname": "10.0.0.2",
                    "platform": "nxos",
                },
            }


    plugins = genja.PluginManager()
    plugins.register_plugin(ApiInventoryPlugin())

    settings = genja.Settings(
        inventory=genja.InventoryConfig(plugin="api_inventory"),
    )

    runtime = await genja.Genja.from_settings_async(
        settings,
        plugin_manager=plugins,
    )

    runtime = await genja.Genja.from_settings_file_async(
        "settings.yaml",
        plugin_manager=plugins,
    )

    for host_id in runtime.host_ids():
        print(host_id)
    ```

## Inventory Transforms

Inventory transforms can normalize or enrich inventory values when they are
accessed. They are documented in detail in [Transforms](transforms.md).

A transform may implement one, multiple, or all of these hooks:

- `transform_host`
- `transform_group`
- `transform_defaults`

Missing hooks pass the original value through unchanged. Genja passes the same
optional `transform_function_options` value to every implemented hook, so use
nested keys when different hooks need different settings.

```yaml
inventory:
  plugin: FileInventoryPlugin
  options:
    hosts_file: ./hosts.yaml
  transform_function: normalize_inventory
  transform_function_options:
    hostname_suffix: ".lab"
    defaults:
      platform: linux
```

## Load Inventory

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;

    fn main() -> Result<(), genja::GenjaError> {
        let genja = Genja::from_settings_file("settings.yaml")?;

        for host_id in genja.host_ids() {
            println!("{host_id}");
        }

        Ok(())
    }
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja as genja_lib

    genja = genja_lib.Genja.from_settings_file("settings.yaml")

    for host_id in genja.host_ids():
        print(host_id)
    ```

## Inline Inventory

Use inline inventory for small scripts, tests, or generated inventories.

=== ":fontawesome-brands-rust: Rust"

    ```rust
    use genja::Genja;
    use genja::genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};

    let mut hosts = Hosts::new();
    hosts.add_host(
        "router1",
        Host::builder()
            .hostname("10.0.0.1")
            .platform("ios")
            .build(),
    );

    let inventory = Inventory::builder().hosts(hosts).build();
    let genja = Genja::from_inventory(inventory);
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    import genja as genja_lib

    genja = genja_lib.Genja.from_hosts({
        "router1": {
            "hostname": "10.0.0.1",
            "platform": "ios",
        }
    })
    ```

## Filtering Hosts

Filtering creates a new runtime with the same inventory, settings, and plugins,
but with a narrower selected host list.

Use `filter_by_key` to select hosts where a key exists:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    let hosts_with_site = genja.filter_by_key("data.site.name")?;
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    hosts_with_site = genja.filter_by_key("data.site.name")
    ```

Use `filter_by_key_value` to match values with a regular expression:

=== ":fontawesome-brands-rust: Rust"

    ```rust
    let core_site = genja.filter_by_key_value("data.site.name", "^core$")?;
    ```

=== ":fontawesome-brands-python: Python"

    ```python
    core_site = genja.filter_by_key_value("data.site.name", "^core$")
    ```

Use Python `filter_hosts` when host selection is easier to express as code:

=== ":fontawesome-brands-python: Python"

    ```python
    lab_ios = genja.filter_hosts(
        lambda host: (
            host["platform"] == "ios"
            and host["data"]["site"]["name"] == "lab-a"
        )
    )
    ```

Plain keys can match nested objects recursively. Dot paths such as
`data.site.name` match from the host root or a nested object.

### Selecting Hosts by Result

Use `filter_by_result` to select hosts by a task's recorded outcomes. First,
choose which task's results to pass to the filter. A run returns one result tree
for each top-level task (a root task), in execution order. Each tree contains
that task's host results and the results of its subtasks. The filter uses the
single tree you pass to it; it does not select the first result automatically.

**Choose a result tree by its zero-based index before filtering.** Index `0`
selects the first root task's tree, index `1` selects the second, and so on.
The index refers to a root task in execution order, not to a host or subtask.
Choose an index that exists in the run's results; a single-root run has only
index `0`. The Rust and Python examples below show how to index the collection
and pass the selected tree to `filter_by_result`.

For example, a run that executes a backup task followed by a verification task
returns two result trees. Choose index `0` to select hosts by their backup
outcomes, or index `1` to select hosts by their verification outcomes.
Then choose how much of that tree to search. Root-only scope checks the chosen
task's own host results. Recursive scope also checks all of its nested subtasks.
For the backup tree, recursive scope can match a failed backup subtask, but it
does not search the separate verification tree. Combining outcomes from several
top-level tasks is outside this filter's scope.

In either scope, a host matches if any examined result has the requested outcome.
Passed matching includes passes with warnings, and skipped matching includes
any recorded skip reason. Missing results
do not match. A host with a passed root and failed subtask matches both recursive
passed and failed selections. Matching does not calculate an overall tree outcome.

Matches use inventory host IDs, rather than hostnames or addresses. Matches are
intersected with the current selection in inventory order; unknown IDs are
excluded and no matches produce an empty selection. The new runtime
shares inventory and connection state. Chained filters intersect their matches.

A recorded timeout failure matches failed selection; a skip with reason
`timeout_cleanup_unconfirmed` matches skipped selection. Selection does not
confirm cleanup or mark hosts safe or recovered. Later runs retain eligibility
and connection admission checks.

=== ":fontawesome-brands-rust: Rust"

    Select a root from `run.task_results()` and supply one outcome and an explicit
    scope:

    In this example, `[0]` explicitly chooses the first root's result tree.
    Use `[1]` to choose the second root when the run contains at least two roots.

    ```rust
    use genja::{ResultOutcome, ResultScope};

    let run = genja.run_task(BackupTask, 1)?;
    let root = &run.task_results()[0];
    let failed = genja.filter_by_result(
        root, ResultOutcome::Failed, ResultScope::RootOnly,
    )?;
    let diagnostics = failed.run_task(DiagnosticTask, 0)?;
    ```

    `BackupTask` and `DiagnosticTask` are application-defined tasks, and `genja`
    is an existing runtime. The backup run allows one level of subtasks. Increase
    its depth limit if the task has deeper nesting.

    To also select hosts whose subtasks failed, use recursive scope with the
    original backup results:

    ```rust
    let failed_anywhere = genja.filter_by_result(
        root, ResultOutcome::Failed, ResultScope::Recursive,
    )?;
    ```

    Use `ResultOutcome::Passed` or `ResultOutcome::Skipped` to select the other
    outcome categories.

=== ":fontawesome-brands-python: Python"

    Select a root from `run.task_results` and supply one `ResultOutcome` and an
    explicit keyword-only `scope`. Both selectors require enum values.

    `root = run.task_results[0]` explicitly chooses the first root's result tree.
    Use `run.task_results[1]` to choose the second root when the run contains at
    least two roots. Pass the chosen tree to the filter, rather than the entire
    `run.task_results` list.

    ```python
    from genja import ResultOutcome, ResultScope, TaskRunOptions

    run = genja.run_task(BackupTask, run_options=TaskRunOptions(max_depth=1))
    root = run.task_results[0]
    failed = genja.filter_by_result(
        root, ResultOutcome.FAILED, scope=ResultScope.ROOT_ONLY,
    )
    diagnostics = failed.run_task(DiagnosticTask)
    ```

    `BackupTask` and `DiagnosticTask` are application-defined tasks, and `genja`
    is an existing runtime. The backup run allows one level of subtasks. Increase
    its depth limit if the task has deeper nesting.

    To also select hosts whose subtasks failed, use recursive scope with the
    original backup results:

    ```python
    failed_anywhere = genja.filter_by_result(
        root, ResultOutcome.FAILED, scope=ResultScope.RECURSIVE,
    )
    ```

    Use `ResultOutcome.PASSED` or `ResultOutcome.SKIPPED` to select the other
    outcome categories.

## Shared Example Data

The repository includes shared example inventory files:

- `genja/examples/inventory/hosts.yaml`
- `genja/examples/inventory/hosts.json`

Rust examples under `genja/examples/*.rs` and Python examples under
`genja/examples/python` use this inventory data.
