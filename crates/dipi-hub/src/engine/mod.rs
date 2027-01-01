use crate::hub::HubInner;
use crate::store::{
    GroupRecord, InboxRecord, RequestRecord, StoreState, WatchRecord, WatchTargetRecord, now_ms,
};
use dipi_core::agent::{PromptOrigin, QueuedPrompt};
use dipi_session_api::{
    AggregateMode, ControlError, FailedTarget, NotifyMode, OnTargetError, SessionControlPolicy,
    WatchResult, WatchTargetResult,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WATCH_RETENTION_MS: i64 = 5 * 60 * 1000;

mod aggregation;
mod cleanup;
mod inbox;
mod recovery;
mod requests;
mod watches;

pub(crate) use aggregation::*;
pub(crate) use cleanup::*;
pub(crate) use inbox::*;
pub(crate) use recovery::*;
pub(crate) use requests::*;
pub(crate) use watches::*;

pub(crate) async fn process_all(
    inner: &Arc<HubInner>,
    watch_woken: bool,
    poll_due: bool,
) -> Result<(), ControlError> {
    process_requests(inner).await?;
    if watch_woken || poll_due {
        process_watches(inner).await?;
    }
    process_inbox_delivery(inner).await?;
    crate::Hub {
        inner: inner.clone(),
    }
    .sync_leases()
    .await;
    Ok(())
}

// Small helper to avoid a circular Hub type in process functions: construct a
// transient Hub wrapper around the existing inner Arc.
pub(crate) trait InnerHubExt {
    fn hub(&self) -> crate::Hub;
}

impl InnerHubExt for Arc<HubInner> {
    fn hub(&self) -> crate::Hub {
        crate::Hub {
            inner: self.clone(),
        }
    }
}

fn inner_hub(inner: &Arc<HubInner>) -> crate::Hub {
    crate::Hub {
        inner: inner.clone(),
    }
}

#[cfg(test)]
mod tests;
