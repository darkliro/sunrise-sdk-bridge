//! Bounded admin console panel registry, snapshot collection, and action dispatch.

use std::collections::{BTreeMap, VecDeque};

use sunrise_plugin_sdk::admin_panel::{
    AdminConsoleHost, EvidenceRef, PanelAction, PanelDescriptor, PanelLink, PanelWidget,
};
use sunrise_plugin_sdk::component::{Component, ComponentContent, HoverEvent};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};

pub const MAX_PANELS: usize = 256;
pub const MAX_WIDGETS_PER_PANEL: usize = 64;
pub const MAX_LINKS_PER_PANEL: usize = 32;
pub const MAX_EVIDENCE_PER_PANEL: usize = 32;
pub const MAX_TABLE_COLUMNS: usize = 32;
pub const MAX_TABLE_ROWS: usize = 128;
pub const MAX_HEATMAP_CELLS: usize = 4096;
pub const MAX_TIMELINE_ENTRIES: usize = 256;
pub const MAX_TIME_SERIES_POINTS: usize = 1024;
pub const MAX_LOG_LINES: usize = 512;
pub const MAX_LINK_LIST_LINKS: usize = 64;
pub const MAX_ID_LEN: usize = 128;
pub const MAX_STRING_LEN: usize = 2048;
pub const MAX_PAYLOAD_ENTRIES: usize = 64;
pub const MAX_EVIDENCE_ENTRIES: usize = 256;
pub const MAX_EVIDENCE_BYTES: usize = 1024 * 1024;
pub const MAX_TOTAL_EVIDENCE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DISPATCHED_ACTIONS: usize = 256;
pub const MAX_ACTION_HANDLERS: usize = 512;
pub const MAX_COMPONENT_DEPTH: usize = 16;
pub const MAX_COMPONENT_NODES: usize = 256;
pub const MAX_COMPONENT_TEXT_LEN: usize = MAX_STRING_LEN;

type ActionHandler = Box<dyn FnMut(&PanelAction) -> SdkResult<()> + Send>;

struct HandlerEntry {
    owner: String,
    handler: ActionHandler,
}

struct EvidenceEntry {
    owner: String,
    bytes: Vec<u8>,
}

/// Bridge admin console registry with bounded panels, evidence, and action dispatch.
#[derive(Default)]
pub struct BridgeAdminConsoleHost {
    panels: BTreeMap<String, PanelDescriptor>,
    panel_owners: BTreeMap<String, String>,
    evidence: BTreeMap<(String, String), EvidenceEntry>,
    evidence_bytes: usize,
    handlers: BTreeMap<(String, String), HandlerEntry>,
    dispatched: VecDeque<PanelAction>,
}

impl BridgeAdminConsoleHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn panel_count(&self) -> usize {
        self.panels.len()
    }

    pub fn has_panel(&self, id: &str) -> bool {
        self.panels.contains_key(id)
    }

    pub fn register_panel(&mut self, plugin: &str, panel: PanelDescriptor) -> SdkResult<()> {
        validate_owner(plugin)?;
        validate_panel(&panel)?;
        if !self.panels.contains_key(&panel.id) && self.panels.len() >= MAX_PANELS {
            return Err(SdkError::InvalidArgument(format!(
                "panel registry is full (max {MAX_PANELS})"
            )));
        }
        if let Some(owner) = self.panel_owners.get(&panel.id)
            && owner != plugin
        {
            return Err(SdkError::InvalidArgument(format!(
                "panel {} is owned by another plugin",
                panel.id
            )));
        }
        if let Some(existing) = self.panels.get(&panel.id)
            && panel.revision < existing.revision
        {
            return Err(SdkError::InvalidArgument(format!(
                "stale panel revision {} for {} (current {})",
                panel.revision, panel.id, existing.revision
            )));
        }
        let sanitized = sanitize_panel(panel);
        self.panel_owners
            .insert(sanitized.id.clone(), plugin.to_owned());
        self.panels.insert(sanitized.id.clone(), sanitized);
        Ok(())
    }

    pub fn unregister_panel(&mut self, plugin: &str, id: &str) -> bool {
        if self
            .panel_owners
            .get(id)
            .is_some_and(|owner| owner == plugin)
        {
            self.panel_owners.remove(id);
            self.panels.remove(id);
            self.handlers.retain(|(panel, _), _| panel != id);
            true
        } else {
            false
        }
    }

    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        let panel_ids: Vec<String> = self
            .panel_owners
            .iter()
            .filter(|(_, owner)| owner.as_str() == plugin)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &panel_ids {
            self.panel_owners.remove(id);
            self.panels.remove(id);
        }
        self.handlers
            .retain(|(panel, _), entry| entry.owner != plugin && !panel_ids.contains(panel));
        let evidence_keys: Vec<(String, String)> = self
            .evidence
            .iter()
            .filter(|(_, entry)| entry.owner == plugin)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &evidence_keys {
            if let Some(entry) = self.evidence.remove(key) {
                self.evidence_bytes = self.evidence_bytes.saturating_sub(entry.bytes.len());
            }
        }
        panel_ids.len() + evidence_keys.len()
    }

    pub fn put_evidence(
        &mut self,
        plugin: &str,
        reference: EvidenceRef,
        bytes: Vec<u8>,
    ) -> SdkResult<()> {
        validate_owner(plugin)?;
        validate_reference(&reference)?;
        if bytes.len() > MAX_EVIDENCE_BYTES {
            return Err(SdkError::InvalidArgument(format!(
                "evidence blob exceeds {MAX_EVIDENCE_BYTES} bytes"
            )));
        }
        let key = (reference.kind.clone(), reference.id.clone());
        if let Some(existing) = self.evidence.get(&key)
            && existing.owner != plugin
        {
            return Err(SdkError::InvalidArgument(format!(
                "evidence {}:{} is owned by another plugin",
                reference.kind, reference.id
            )));
        }
        if !self.evidence.contains_key(&key) && self.evidence.len() >= MAX_EVIDENCE_ENTRIES {
            return Err(SdkError::InvalidArgument(format!(
                "evidence store is full (max {MAX_EVIDENCE_ENTRIES})"
            )));
        }
        let replaced = self
            .evidence
            .get(&key)
            .map(|entry| entry.bytes.len())
            .unwrap_or(0);
        let next_total = self
            .evidence_bytes
            .saturating_sub(replaced)
            .saturating_add(bytes.len());
        if next_total > MAX_TOTAL_EVIDENCE_BYTES {
            return Err(SdkError::InvalidArgument(format!(
                "evidence store exceeds {MAX_TOTAL_EVIDENCE_BYTES} bytes"
            )));
        }
        self.evidence_bytes = next_total;
        self.evidence.insert(
            key,
            EvidenceEntry {
                owner: plugin.to_owned(),
                bytes,
            },
        );
        Ok(())
    }

    pub fn remove_evidence(&mut self, plugin: &str, reference: &EvidenceRef) -> bool {
        let key = (reference.kind.clone(), reference.id.clone());
        if self
            .evidence
            .get(&key)
            .is_some_and(|entry| entry.owner == plugin)
        {
            if let Some(entry) = self.evidence.remove(&key) {
                self.evidence_bytes = self.evidence_bytes.saturating_sub(entry.bytes.len());
            }
            true
        } else {
            false
        }
    }

    pub fn evidence_bytes(&self) -> usize {
        self.evidence_bytes
    }

    pub fn register_action_handler<F>(
        &mut self,
        plugin: &str,
        panel: &str,
        action: &str,
        handler: F,
    ) -> SdkResult<()>
    where
        F: FnMut(&PanelAction) -> SdkResult<()> + Send + 'static,
    {
        validate_owner(plugin)?;
        validate_name("panel", panel)?;
        validate_name("action", action)?;
        match self.panel_owners.get(panel) {
            Some(owner) if owner == plugin => {}
            Some(_) => {
                return Err(SdkError::InvalidArgument(format!(
                    "panel {panel} is owned by another plugin"
                )));
            }
            None => {
                return Err(SdkError::InvalidArgument(format!(
                    "panel {panel} is not owned by plugin {plugin}"
                )));
            }
        }
        let key = (panel.to_owned(), action.to_owned());
        if !self.handlers.contains_key(&key) && self.handlers.len() >= MAX_ACTION_HANDLERS {
            return Err(SdkError::InvalidArgument(format!(
                "action handler registry is full (max {MAX_ACTION_HANDLERS})"
            )));
        }
        self.handlers.insert(
            key,
            HandlerEntry {
                owner: plugin.to_owned(),
                handler: Box::new(handler),
            },
        );
        Ok(())
    }

    pub fn submit_panel_action(&mut self, action: PanelAction) -> SdkResult<()> {
        validate_name("panel", &action.panel)?;
        validate_name("action", &action.action)?;
        if action.payload.len() > MAX_PAYLOAD_ENTRIES {
            return Err(SdkError::InvalidArgument(format!(
                "panel action payload exceeds {MAX_PAYLOAD_ENTRIES} entries"
            )));
        }
        for (key, value) in &action.payload {
            if key.len() > MAX_STRING_LEN || value.len() > MAX_STRING_LEN {
                return Err(SdkError::InvalidArgument(
                    "panel action payload string too long".to_owned(),
                ));
            }
        }
        let Some(panel) = self.panels.get(&action.panel) else {
            return Err(SdkError::InvalidArgument(format!(
                "unknown panel: {}",
                action.panel
            )));
        };
        if action.revision != panel.revision {
            return Err(SdkError::InvalidArgument(format!(
                "stale panel revision {} for {} (current {})",
                action.revision, action.panel, panel.revision
            )));
        }
        let key = (action.panel.clone(), action.action.clone());
        let mut entry = self.handlers.remove(&key);
        let outcome = match entry.as_mut() {
            Some(entry) => (entry.handler)(&action),
            None => Ok(()),
        };
        if let Some(entry) = entry {
            self.handlers.insert(key, entry);
        }
        outcome?;
        if self.dispatched.len() >= MAX_DISPATCHED_ACTIONS {
            self.dispatched.pop_front();
        }
        self.dispatched.push_back(action);
        Ok(())
    }

    pub fn dispatched_len(&self) -> usize {
        self.dispatched.len()
    }

    pub fn take_dispatched_actions(&mut self) -> Vec<PanelAction> {
        self.dispatched.drain(..).collect()
    }

    pub fn clear_dispatched_actions(&mut self) {
        self.dispatched.clear();
    }

    pub fn panels(&self) -> Vec<PanelDescriptor> {
        self.panels
            .values()
            .map(sanitize_panel_ref)
            .take(MAX_PANELS)
            .collect()
    }

    pub fn collect_snapshot(&self) -> Vec<PanelDescriptor> {
        self.panels()
    }

    pub fn panel(&self, id: &str) -> Option<PanelDescriptor> {
        self.panels.get(id).map(sanitize_panel_ref)
    }

    pub fn evidence(&self, reference: &EvidenceRef) -> Option<Vec<u8>> {
        let key = (reference.kind.clone(), reference.id.clone());
        self.evidence.get(&key).map(|entry| entry.bytes.clone())
    }
}

impl AdminConsoleHost for BridgeAdminConsoleHost {
    fn panels(&self) -> Vec<PanelDescriptor> {
        BridgeAdminConsoleHost::panels(self)
    }

    fn panel(&self, id: &str) -> Option<PanelDescriptor> {
        BridgeAdminConsoleHost::panel(self, id)
    }

    fn submit_panel_action(&mut self, action: PanelAction) -> SdkResult<()> {
        BridgeAdminConsoleHost::submit_panel_action(self, action)
    }

    fn evidence(&self, reference: &EvidenceRef) -> Option<Vec<u8>> {
        BridgeAdminConsoleHost::evidence(self, reference)
    }
}

fn validate_owner(owner: &str) -> SdkResult<()> {
    if owner.is_empty() || owner.len() > MAX_ID_LEN || owner.contains('\0') {
        return Err(SdkError::InvalidArgument(
            "invalid plugin owner name".to_owned(),
        ));
    }
    Ok(())
}

fn validate_name(kind: &str, value: &str) -> SdkResult<()> {
    if value.is_empty() || value.len() > MAX_ID_LEN || value.contains('\0') {
        return Err(SdkError::InvalidArgument(format!(
            "invalid {kind} identifier"
        )));
    }
    Ok(())
}

fn validate_reference(reference: &EvidenceRef) -> SdkResult<()> {
    validate_name("evidence kind", &reference.kind)?;
    validate_name("evidence id", &reference.id)?;
    if reference
        .label
        .as_deref()
        .is_some_and(|label| label.len() > MAX_STRING_LEN)
        || reference
            .uri
            .as_deref()
            .is_some_and(|uri| uri.len() > MAX_STRING_LEN)
    {
        return Err(SdkError::InvalidArgument(
            "evidence reference string too long".to_owned(),
        ));
    }
    Ok(())
}

fn validate_component(component: &Component, label: &str) -> SdkResult<()> {
    fn check_string(value: &str, label: &str) -> SdkResult<()> {
        if value.len() > MAX_STRING_LEN {
            return Err(SdkError::InvalidArgument(format!(
                "{label} string too long"
            )));
        }
        Ok(())
    }

    fn walk(
        component: &Component,
        depth: usize,
        nodes: &mut usize,
        text_bytes: &mut usize,
        label: &str,
    ) -> SdkResult<()> {
        if depth > MAX_COMPONENT_DEPTH {
            return Err(SdkError::InvalidArgument(format!(
                "{label} exceeds component depth cap {MAX_COMPONENT_DEPTH}"
            )));
        }
        *nodes = nodes.saturating_add(1);
        if *nodes > MAX_COMPONENT_NODES {
            return Err(SdkError::InvalidArgument(format!(
                "{label} exceeds component node cap {MAX_COMPONENT_NODES}"
            )));
        }
        check_string(&component.content, label)?;
        *text_bytes = text_bytes.saturating_add(component.content.len());
        if let Some(insertion) = &component.insertion {
            check_string(insertion, label)?;
        }
        match &component.kind {
            Some(ComponentContent::Text(text)) => {
                check_string(text, label)?;
                *text_bytes = text_bytes.saturating_add(text.len());
            }
            Some(ComponentContent::Translatable {
                key,
                fallback,
                args,
            }) => {
                check_string(key, label)?;
                *text_bytes =
                    text_bytes.saturating_add(fallback.as_deref().map_or(key.len(), str::len));
                if let Some(fallback) = fallback {
                    check_string(fallback, label)?;
                }
                for arg in args {
                    walk(arg, depth + 1, nodes, text_bytes, label)?;
                }
            }
            Some(ComponentContent::Keybind(key)) => {
                check_string(key, label)?;
                *text_bytes = text_bytes.saturating_add(key.len());
            }
            Some(ComponentContent::Score { name, objective }) => {
                check_string(name, label)?;
                check_string(objective, label)?;
                *text_bytes = text_bytes.saturating_add(name.len() + objective.len() + 1);
            }
            Some(ComponentContent::Selector { pattern, separator }) => {
                check_string(pattern, label)?;
                *text_bytes = text_bytes.saturating_add(pattern.len());
                if let Some(separator) = separator {
                    walk(separator, depth + 1, nodes, text_bytes, label)?;
                }
            }
            _ => {}
        }
        match &component.hover_event {
            Some(HoverEvent::ShowText(inner)) => {
                walk(inner, depth + 1, nodes, text_bytes, label)?;
            }
            Some(HoverEvent::ShowItem {
                components: Some(components),
                ..
            }) => {
                check_string(components, label)?;
            }
            Some(HoverEvent::ShowEntity {
                name: Some(name), ..
            }) => {
                walk(name, depth + 1, nodes, text_bytes, label)?;
            }
            _ => {}
        }
        for child in &component.children {
            walk(child, depth + 1, nodes, text_bytes, label)?;
        }
        if *text_bytes > MAX_COMPONENT_TEXT_LEN {
            return Err(SdkError::InvalidArgument(format!(
                "{label} exceeds component text cap {MAX_COMPONENT_TEXT_LEN} bytes"
            )));
        }
        Ok(())
    }

    let mut nodes = 0usize;
    let mut text_bytes = 0usize;
    walk(component, 0, &mut nodes, &mut text_bytes, label)
}

fn validate_widget(widget: &PanelWidget) -> SdkResult<()> {
    match widget {
        PanelWidget::Text { text } => validate_component(text, "text widget"),
        PanelWidget::Metric { label, unit, value } => {
            if label.len() > MAX_STRING_LEN
                || unit
                    .as_deref()
                    .is_some_and(|unit| unit.len() > MAX_STRING_LEN)
            {
                return Err(SdkError::InvalidArgument(
                    "metric label too long".to_owned(),
                ));
            }
            if !value.is_finite() {
                return Err(SdkError::InvalidArgument(
                    "metric value must be finite".to_owned(),
                ));
            }
            Ok(())
        }
        PanelWidget::Table { columns, rows } => {
            if columns.len() > MAX_TABLE_COLUMNS || rows.len() > MAX_TABLE_ROWS {
                return Err(SdkError::InvalidArgument(
                    "table exceeds widget caps".to_owned(),
                ));
            }
            if columns.iter().any(|column| column.len() > MAX_STRING_LEN) {
                return Err(SdkError::InvalidArgument(
                    "table column too long".to_owned(),
                ));
            }
            for row in rows {
                if row.len() > MAX_TABLE_COLUMNS {
                    return Err(SdkError::InvalidArgument(
                        "table row exceeds column cap".to_owned(),
                    ));
                }
                if row.iter().any(|cell| cell.len() > MAX_STRING_LEN) {
                    return Err(SdkError::InvalidArgument("table cell too long".to_owned()));
                }
            }
            Ok(())
        }
        PanelWidget::InventoryGrid { title, .. } => {
            if let Some(title) = title {
                validate_component(title, "inventory grid title")?;
            }
            Ok(())
        }
        PanelWidget::ChunkHeatmap { cells, .. } => {
            if cells.len() > MAX_HEATMAP_CELLS {
                return Err(SdkError::InvalidArgument(
                    "chunk heatmap exceeds cell cap".to_owned(),
                ));
            }
            Ok(())
        }
        PanelWidget::TimelineDiff { entries } => {
            if entries.len() > MAX_TIMELINE_ENTRIES
                || entries.iter().any(|(_, text)| text.len() > MAX_STRING_LEN)
            {
                return Err(SdkError::InvalidArgument(
                    "timeline diff exceeds widget caps".to_owned(),
                ));
            }
            Ok(())
        }
        PanelWidget::TimeSeries { points } => {
            if points.len() > MAX_TIME_SERIES_POINTS
                || points.iter().any(|(_, value)| !value.is_finite())
            {
                return Err(SdkError::InvalidArgument(
                    "time series exceeds widget caps".to_owned(),
                ));
            }
            Ok(())
        }
        PanelWidget::Log { lines } => {
            if lines.len() > MAX_LOG_LINES || lines.iter().any(|line| line.len() > MAX_STRING_LEN) {
                return Err(SdkError::InvalidArgument(
                    "log widget exceeds caps".to_owned(),
                ));
            }
            Ok(())
        }
        PanelWidget::LinkList { links } => {
            if links.len() > MAX_LINK_LIST_LINKS
                || links.iter().any(|link| link.target.len() > MAX_STRING_LEN)
            {
                return Err(SdkError::InvalidArgument(
                    "link list exceeds widget caps".to_owned(),
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_panel(panel: &PanelDescriptor) -> SdkResult<()> {
    validate_name("panel", &panel.id)?;
    validate_component(&panel.title, "panel title")?;
    if panel.widgets.len() > MAX_WIDGETS_PER_PANEL {
        return Err(SdkError::InvalidArgument(format!(
            "panel has more than {MAX_WIDGETS_PER_PANEL} widgets"
        )));
    }
    if panel.links.len() > MAX_LINKS_PER_PANEL {
        return Err(SdkError::InvalidArgument(format!(
            "panel has more than {MAX_LINKS_PER_PANEL} links"
        )));
    }
    if panel.evidence.len() > MAX_EVIDENCE_PER_PANEL {
        return Err(SdkError::InvalidArgument(format!(
            "panel has more than {MAX_EVIDENCE_PER_PANEL} evidence refs"
        )));
    }
    for widget in &panel.widgets {
        validate_widget(widget)?;
    }
    for link in &panel.links {
        if link.target.len() > MAX_STRING_LEN {
            return Err(SdkError::InvalidArgument(
                "panel link target too long".to_owned(),
            ));
        }
    }
    for evidence in &panel.evidence {
        validate_reference(evidence)?;
    }
    Ok(())
}

fn truncate(value: &str, max_len: usize) -> String {
    if value.len() <= max_len {
        return value.to_owned();
    }
    let mut end = max_len;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn sanitize_widget(widget: &PanelWidget) -> PanelWidget {
    let mut widget = widget.clone();
    match &mut widget {
        PanelWidget::Text { .. } | PanelWidget::InventoryGrid { .. } => {}
        PanelWidget::Metric { label, unit, .. } => {
            *label = truncate(label, MAX_STRING_LEN);
            if let Some(unit) = unit {
                *unit = truncate(unit, MAX_STRING_LEN);
            }
        }
        PanelWidget::Table { columns, rows } => {
            columns.truncate(MAX_TABLE_COLUMNS);
            for column in columns.iter_mut() {
                *column = truncate(column, MAX_STRING_LEN);
            }
            rows.truncate(MAX_TABLE_ROWS);
            for row in rows.iter_mut() {
                row.truncate(MAX_TABLE_COLUMNS);
                for cell in row.iter_mut() {
                    *cell = truncate(cell, MAX_STRING_LEN);
                }
            }
        }
        PanelWidget::ChunkHeatmap { cells, .. } => {
            cells.truncate(MAX_HEATMAP_CELLS);
        }
        PanelWidget::TimelineDiff { entries } => {
            entries.truncate(MAX_TIMELINE_ENTRIES);
            for (_, text) in entries.iter_mut() {
                *text = truncate(text, MAX_STRING_LEN);
            }
        }
        PanelWidget::TimeSeries { points } => {
            points.truncate(MAX_TIME_SERIES_POINTS);
        }
        PanelWidget::Log { lines } => {
            lines.truncate(MAX_LOG_LINES);
            for line in lines.iter_mut() {
                *line = truncate(line, MAX_STRING_LEN);
            }
        }
        PanelWidget::LinkList { links } => {
            links.truncate(MAX_LINK_LIST_LINKS);
            for link in links.iter_mut() {
                link.target = truncate(&link.target, MAX_STRING_LEN);
            }
        }
        _ => {}
    }
    widget
}

fn sanitize_reference(reference: &EvidenceRef) -> EvidenceRef {
    let mut reference = reference.clone();
    reference.kind = truncate(&reference.kind, MAX_ID_LEN);
    reference.id = truncate(&reference.id, MAX_ID_LEN);
    if let Some(label) = &reference.label {
        reference.label = Some(truncate(label, MAX_STRING_LEN));
    }
    if let Some(uri) = &reference.uri {
        reference.uri = Some(truncate(uri, MAX_STRING_LEN));
    }
    reference
}

fn sanitize_link(link: &PanelLink) -> PanelLink {
    let mut link = link.clone();
    link.target = truncate(&link.target, MAX_STRING_LEN);
    link
}

fn sanitize_panel_ref(panel: &PanelDescriptor) -> PanelDescriptor {
    let mut out = panel.clone();
    out.id = truncate(&out.id, MAX_ID_LEN);
    out.widgets = out
        .widgets
        .iter()
        .take(MAX_WIDGETS_PER_PANEL)
        .map(sanitize_widget)
        .collect();
    out.links = out
        .links
        .iter()
        .take(MAX_LINKS_PER_PANEL)
        .map(sanitize_link)
        .collect();
    out.evidence = out
        .evidence
        .iter()
        .take(MAX_EVIDENCE_PER_PANEL)
        .map(sanitize_reference)
        .collect();
    out
}

fn sanitize_panel(panel: PanelDescriptor) -> PanelDescriptor {
    sanitize_panel_ref(&panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::component::Component;
    use sunrise_plugin_sdk::identity::InventoryId;

    fn panel(id: &str) -> PanelDescriptor {
        PanelDescriptor::new(id, Component::text("Panel"))
    }

    #[test]
    fn put_evidence_rejects_cross_plugin_overwrite() {
        let mut host = BridgeAdminConsoleHost::new();
        let reference = EvidenceRef::new("log", "one");
        host.put_evidence("alpha", reference.clone(), b"alpha".to_vec())
            .expect("alpha evidence");
        let err = host
            .put_evidence("beta", reference.clone(), b"beta".to_vec())
            .expect_err("beta must not overwrite alpha evidence");
        assert!(err.to_string().contains("owned by another plugin"));
        assert_eq!(host.evidence(&reference), Some(b"alpha".to_vec()));
    }

    #[test]
    fn register_action_handler_requires_panel_ownership() {
        let mut host = BridgeAdminConsoleHost::new();
        let err = host
            .register_action_handler("alpha", "ghost", "run", |_| Ok(()))
            .expect_err("unowned panel must be rejected");
        assert!(err.to_string().contains("not owned"));
        host.register_panel("alpha", panel("alpha-panel"))
            .expect("register panel");
        let err = host
            .register_action_handler("beta", "alpha-panel", "run", |_| Ok(()))
            .expect_err("foreign panel must be rejected");
        assert!(err.to_string().contains("owned by another plugin"));
        host.register_action_handler("alpha", "alpha-panel", "run", |_| Ok(()))
            .expect("owner handler");
    }

    #[test]
    fn oversized_text_and_titles_are_rejected() {
        let mut host = BridgeAdminConsoleHost::new();
        let huge = Component::text("x".repeat(MAX_STRING_LEN + 1));
        let err = host
            .register_panel(
                "alpha",
                panel("huge-title").with_widget(PanelWidget::new(huge)),
            )
            .expect_err("oversized text widget must be rejected");
        assert!(err.to_string().contains("too long"));

        let deep = {
            let mut component = Component::text("leaf");
            for _ in 0..=MAX_COMPONENT_DEPTH {
                component = Component {
                    children: vec![component],
                    ..Component::default()
                };
            }
            component
        };
        let err = host
            .register_panel("alpha", PanelDescriptor::new("deep-title", deep.clone()))
            .expect_err("deep title must be rejected");
        assert!(err.to_string().contains("depth"));

        let grid = PanelWidget::InventoryGrid {
            inventory_id: InventoryId::new(1),
            title: Some(Component::text("y".repeat(MAX_STRING_LEN + 1))),
        };
        let err = host
            .register_panel("alpha", panel("grid").with_widget(grid))
            .expect_err("oversized grid title must be rejected");
        assert!(err.to_string().contains("too long"));
    }
}
