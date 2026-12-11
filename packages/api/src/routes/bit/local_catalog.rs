use std::sync::{Arc, OnceLock, Weak};

use flow_like::{
    bit::Bit,
    hub::{BitSearchQuery, Hub, LocalBitCatalog},
};
use flow_like_types::{Result, anyhow, async_trait};

use crate::state::{AppState, State};

const LANGUAGE: &str = "en";

/// This hub's Bits for the runtime, read from its own database. The state is held
/// weakly because the runtime states that use this catalog are cached on it.
pub(crate) struct HubBitCatalog {
    state: Weak<State>,
    hub: OnceLock<Hub>,
}

impl HubBitCatalog {
    pub(crate) fn new(state: &AppState) -> Self {
        Self {
            state: Arc::downgrade(state),
            hub: OnceLock::new(),
        }
    }

    fn state(&self) -> Result<AppState> {
        self.state
            .upgrade()
            .ok_or_else(|| anyhow!("The API serving this hub's Bits has shut down"))
    }
}

#[async_trait]
impl LocalBitCatalog for HubBitCatalog {
    async fn hub(&self) -> Result<Hub> {
        if let Some(hub) = self.hub.get() {
            return Ok(hub.clone());
        }
        let state = self.state()?;
        let public = crate::public_hub_value(serde_json::to_value(&state.platform_config)?);
        let hub: Hub = serde_json::from_value(public)?;
        Ok(self.hub.get_or_init(|| hub).clone())
    }

    async fn get_bit(&self, bit_id: &str) -> Result<Option<Bit>> {
        super::get_bit::load_bit(&self.state()?, bit_id, LANGUAGE)
            .await
            .map_err(|error| {
                anyhow!("Reading Bit {bit_id} from this hub's database failed: {error}")
            })
    }

    async fn search_bits(&self, query: &BitSearchQuery) -> Result<Vec<Bit>> {
        super::search_bits::load_bits(&self.state()?, query, LANGUAGE)
            .await
            .map_err(|error| anyhow!("Searching this hub's Bits failed: {error}"))
    }
}
