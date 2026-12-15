use async_trait::async_trait;
use genja_core::inventory::{ConnectionKey, ResolvedConnectionParams};
use genja_plugin_manager::plugin_types::{Plugin, PluginConnection};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginA {
    key: Option<ConnectionKey>,
    alive: bool,
}

impl PluginA {
    fn with_key(key: ConnectionKey) -> Self {
        Self {
            key: Some(key),
            alive: false,
        }
    }
}

impl Plugin for PluginA {
    fn name(&self) -> String {
        String::from("plugin_a")
    }
}

#[async_trait]
impl PluginConnection for PluginA {
    fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
        Box::new(PluginA::with_key(key.clone()))
    }

    async fn open(
        &mut self,
        _params: &ResolvedConnectionParams,
    ) -> Result<(), genja_core::inventory::ConnectionOpenError> {
        println!("Opening connection in Plugin A");
        self.alive = true;
        Ok(())
    }

    fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
        println!("Closing connection in Plugin A");
        self.alive = false;
        Ok(self
            .key
            .clone()
            .unwrap_or_else(|| ConnectionKey::new("plugin_a", "connection")))
    }

    fn is_alive(&self) -> bool {
        self.alive
    }
}

impl PluginA {
    pub fn new_prototype() -> Self {
        Self {
            key: None,
            alive: false,
        }
    }

    pub fn other_method(&self) {
        println!("Executing other method in Plugin A");
    }
}

#[unsafe(no_mangle)]
pub fn create_plugin() -> Box<dyn Plugin> {
    Box::new(PluginA::new_prototype())
}
