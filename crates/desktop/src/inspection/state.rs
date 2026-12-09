//! Retained per-target panel state: memory pages, paging history and the
//! selected draw. Entries are dropped when their session identity no longer
//! resolves.
use std::collections::{BTreeMap, VecDeque};

use serde::Deserialize;
use serde_json::Value;

use super::gpu::DrawArtifact;
use super::{CpuQuery, Panel, SessionTarget};
use lotus_session::supervisor::SessionSummary;

pub(crate) const MEMORY_PAGE_BYTES: u32 = 256;

pub(crate) fn memory_address(offset: u64) -> Option<u32> {
    let Ok(address) = u32::try_from(offset.checked_sub(1)?) else {
        return None;
    };
    Some(address)
}

pub(crate) fn memory_length(address: u32) -> u32 {
    MEMORY_PAGE_BYTES.min(4096 - address % 4096)
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MemoryRegion {
    pub process: u32,
    pub address: u32,
    pub length: u32,
    pub permissions: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MemoryPage {
    pub address: u32,
    pub bytes: Vec<u8>,
    pub paused: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct MemoryInspection {
    pub regions: Vec<MemoryRegion>,
    pub omitted_regions: usize,
    pub page: Option<MemoryPage>,
    pub error: Option<String>,
}

impl MemoryInspection {
    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        let regions = value["regions"].as_array()?;
        let page = value
            .get("memory_page")
            .and_then(|page| {
                (page["bytes"].as_array()?.len() <= MEMORY_PAGE_BYTES as usize)
                    .then(|| MemoryPage::deserialize(page).ok())
                    .flatten()
            })
            .filter(|page| page.bytes.len() <= memory_length(page.address) as usize);
        let error = value["memory_error"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                (value.get("memory_page").is_some() && page.is_none())
                    .then(|| "The worker returned an invalid memory page".into())
            });
        Some(Self {
            regions: regions
                .iter()
                .take(512)
                .filter_map(|region| MemoryRegion::deserialize(region).ok())
                .collect(),
            omitted_regions: regions.len().saturating_sub(512),
            page,
            error,
        })
    }
}

#[derive(Default)]
pub(crate) struct PanelState {
    offset: u64,
    back: VecDeque<u64>,
    pub(crate) cpu: CpuQuery,
    pub(crate) selected_draw: Option<u64>,
    pub(crate) draw_a: Option<DrawArtifact>,
}

impl PanelState {
    pub(crate) fn offset(&self) -> u64 {
        self.offset
    }

    pub(crate) fn set_memory_address(&mut self, address: Option<u32>) {
        self.offset = address.map_or(0, |address| u64::from(address) + 1);
    }

    pub(crate) fn advance(&mut self, next: u64) {
        if next <= self.offset {
            return;
        }
        if self.back.len() == 64 {
            self.back.pop_front();
        }
        self.back.push_back(self.offset);
        self.offset = next;
    }

    pub(crate) fn set_offset(&mut self, offset: u64) {
        self.offset = offset;
    }

    pub(crate) fn back(&mut self) {
        self.offset = self.back.pop_back().unwrap_or(0);
    }
}

#[derive(Default)]
pub(crate) struct InspectorState {
    panels: BTreeMap<(SessionTarget, Panel), PanelState>,
}

impl InspectorState {
    pub(crate) fn panel(&self, target: &SessionTarget, panel: Panel) -> Option<&PanelState> {
        self.panels.get(&(target.clone(), panel))
    }

    pub(crate) fn panel_mut(&mut self, target: &SessionTarget, panel: Panel) -> &mut PanelState {
        self.panels.entry((target.clone(), panel)).or_default()
    }

    pub(crate) fn retain(&mut self, sessions: &[SessionSummary]) {
        self.panels
            .retain(|(target, _), _| target.resolve(sessions).is_some());
    }
}
