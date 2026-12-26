//! Native provider construction and error classification for the host session.
use super::Session;
use crate::provider::chat::Chat;
use crate::{Provider, Result};

pub(super) fn is_context_overflow(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<crate::provider::chat::ContextOverflow>()
}

fn prepare_runtime(
    mut runtime: crate::config::RuntimeModel,
    session_id: &str,
) -> crate::config::RuntimeModel {
    for value in runtime.headers.values_mut() {
        if value.contains("{session_id}") {
            *value = value.replace("{session_id}", session_id);
        }
    }
    runtime
}

impl Session {
    pub fn model(&self) -> Result<Chat> {
        let session_id = self.id();
        let config = prepare_runtime(self.catalog.runtime(&self.fixed.model)?, session_id);
        let mut model = Chat::new(config, self.fixed.model.effort.clone())?;
        self.configure_fallbacks(&mut model);
        let emitter = self.history.emitter();
        model.set_retry_sink(Box::new(move |turn, payload| {
            emitter.emit(turn, "model_retry", payload, None)
        }));
        Ok(model)
    }

    pub(super) fn reconfigure_model(&self, model: &mut impl Provider) -> Result<()> {
        let runtime = prepare_runtime(self.catalog.runtime(&self.fixed.model)?, self.id());
        model.reconfigure(runtime, self.fixed.model.effort.clone())?;
        self.configure_fallbacks(model);
        Ok(())
    }

    fn configure_fallbacks(&self, model: &mut impl Provider) {
        let session_id = self.id();
        let fallbacks = self
            .catalog
            .failover_models(&self.fixed.model)
            .into_iter()
            .map(|rt| prepare_runtime(rt, session_id))
            .collect();
        model.set_fallbacks(fallbacks);
    }
}
