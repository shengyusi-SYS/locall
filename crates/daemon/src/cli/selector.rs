//! A full ID wins for single-item commands. Lists show every matching row.
use anyhow::{Result, bail};
use locall_core::{Device, RemoteService};

const SHORT_ID: usize = 8;

pub(super) fn unique_label(id: &str) -> &str {
    id.get(..SHORT_ID).unwrap_or(id)
}

pub(super) fn matches(filter: Option<&str>, name: &str, id: &str) -> bool {
    filter.is_none_or(|s| name == s || id == s || (s.len() >= SHORT_ID && id.starts_with(s)))
}

pub(super) fn resolve_device<'a>(devices: &'a [Device], identifier: &str) -> Result<&'a Device> {
    resolve(
        devices,
        identifier,
        |device| &device.peer_id,
        |device| &device.name,
    )
}

pub(super) fn remote_service<'a>(
    services: &'a [RemoteService],
    identifier: &str,
) -> Result<&'a RemoteService> {
    resolve(services, identifier, |s| &s.id, |s| &s.name)
}

pub(super) fn resolve<'a, T>(
    items: &'a [T],
    identifier: &str,
    id: impl Fn(&T) -> &str,
    name: impl Fn(&T) -> &str,
) -> Result<&'a T> {
    if let Some(item) = items.iter().find(|item| id(item) == identifier) {
        return Ok(item);
    }
    let candidates: Vec<_> = items
        .iter()
        .filter(|item| matches(Some(identifier), name(item), id(item)))
        .collect();
    match candidates.as_slice() {
        [item] => Ok(*item),
        [] => bail!(tr!("error.notFound", identifier = identifier)),
        items => bail!(tr!(
            "error.ambiguous",
            identifier = identifier,
            choices = items
                .iter()
                .map(|item| format!("{}  {}", name(item), id(item)))
                .collect::<Vec<_>>()
                .join("\n")
        )),
    }
}

#[test]
fn selection_prefers_exact_ids_and_lists_all_matches_in_order() {
    let rows = [("abcdef0123", "共享"), ("abcdef0145", "abcdef0123")];
    let select = |query: &str| resolve(&rows, query, |r| r.0, |r| r.1);
    assert_eq!(select("共享").unwrap(), &rows[0]);
    assert_eq!(select(rows[0].0).unwrap(), &rows[0]);
    assert!(!matches(Some("abcdef0"), rows[0].1, rows[0].0));
    let prefix = unique_label(rows[0].0);
    assert_eq!(prefix, "abcdef01");
    assert!(
        rows.iter()
            .all(|(id, name)| matches(Some(prefix), name, id))
    );
    let error = select(prefix).unwrap_err().to_string();
    assert!(error.contains("共享  abcdef0123\nabcdef0123  abcdef0145"));
}
