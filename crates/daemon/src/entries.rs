//! Service paths are shared by all of a peer's ports. Keep individual addresses actionable.
use std::collections::BTreeMap;

use locall_manage::EntryView;

pub(crate) fn by_service(entries: &[EntryView]) -> Vec<Vec<&EntryView>> {
    let mut groups = BTreeMap::new();
    for view in entries {
        let key = (&view.entry.peer_id, &view.entry.service_id);
        groups.entry(key).or_insert_with(Vec::new).push(view);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    for group in &mut groups {
        group.sort_by_key(|&view| {
            (
                !view.access.usable(),
                !view.entry.enabled,
                view.adapter_id.is_some() && !view.primary,
                view.web_url.is_none(),
                &view.entry.listen_addr,
            )
        });
    }
    groups.sort_by_key(|group| {
        let first = group[0];
        (first.peer_name.as_deref(), first.service_name.as_deref())
    });
    groups
}
