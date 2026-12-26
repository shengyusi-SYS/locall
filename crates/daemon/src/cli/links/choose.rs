//! Interactive path changes use the same operations as scripts.
use anyhow::Result;
use locall_core::{ConnectionPath, LinkMode, PathAction, PathStrategy, ServicePaths};

use super::paths;
use crate::cli::{Control, interactive::select};

pub(super) async fn run(control: &Control) -> Result<()> {
    let mut items: Vec<ServicePaths> = control.get(&["links", "paths"]).await?;
    items.sort_by_cached_key(paths::service_label);
    let item = match items.as_slice() {
        [] => {
            eprintln!("{}", tr!("links.noPaths"));
            return Ok(());
        }
        [only] => only,
        _ => {
            let Some(index) = select(tr!("links.chooseService"), &items, paths::service_label)?
            else {
                return Ok(());
            };
            &items[index]
        }
    };
    eprintln!("{}", paths::service(item));
    let Some(action) = action(item)? else {
        return Ok(());
    };
    let session = &item.routing.session;
    if let Some(path_id) = paths::apply(control, session, action, false).await? {
        let mut options = vec![tr!("links.keep"), tr!("links.switch")];
        if item.routing.mode != LinkMode::Tcp {
            options.push(tr!("links.pin"));
        }
        let next = match select(tr!("links.afterCheck"), &options, |label| (*label).into())? {
            Some(1) => PathAction::Select { path_id },
            Some(2) => PathAction::Pin { path_id },
            _ => return Ok(()),
        };
        paths::apply(control, session, next, false).await?;
    }
    Ok(())
}

fn action(item: &ServicePaths) -> Result<Option<PathAction>> {
    enum Choice {
        Check,
        Switch,
        Pin,
        Prefer,
        Auto,
        Optimize,
    }
    let routing = &item.routing;
    let pref = &routing.preference;
    let selectable = || item.open_paths.iter().filter(|p| p.selectable);
    let mut choices = vec![(tr!("links.check"), Choice::Check)];
    if selectable().any(|p| !p.selected) {
        choices.push((tr!("links.switch"), Choice::Switch));
    }
    if pref.pinned.is_some() || pref.temporary.is_some() {
        choices.push((tr!("links.auto"), Choice::Auto));
    } else if routing.mode == LinkMode::Auto || selectable().count() > 1 {
        choices.push((tr!("links.optimize"), Choice::Optimize));
    }
    if routing.mode != LinkMode::Tcp && selectable().any(|p| pref.pinned_id.as_ref() != Some(&p.id))
    {
        choices.push((tr!("links.pin"), Choice::Pin));
    }
    if routing.mode == LinkMode::Auto {
        choices.push((tr!("links.prefer"), Choice::Prefer));
    }
    let Some(index) = select(tr!("links.choose"), &choices, |(label, _)| (*label).into())? else {
        return Ok(None);
    };
    let (label, choice) = &choices[index];
    match choice {
        Choice::Auto => Ok(Some(PathAction::Auto)),
        Choice::Optimize => Ok(Some(PathAction::Optimize)),
        Choice::Prefer => {
            let mut options = [
                PathStrategy::Latency,
                PathStrategy::Bandwidth,
                PathStrategy::Direct,
                PathStrategy::Tcp,
                PathStrategy::Relay,
            ];
            options.sort_by_key(|s| *s != pref.strategy);
            let choice = select(label, &options, |s| {
                let mark = if *s == pref.strategy { "✓ " } else { "  " };
                let mut text = format!("{mark}{}", paths::strategy_label(*s));
                if *s == PathStrategy::Latency {
                    text.push_str(&format!(" · {}", tr!("monitor.recommended")));
                }
                text
            })?;
            Ok(choice
                .map(|index| options[index])
                .filter(|strategy| *strategy != pref.strategy)
                .map(|strategy| PathAction::Prefer { strategy }))
        }
        Choice::Switch | Choice::Pin => {
            let pin = matches!(choice, Choice::Pin);
            let options: Vec<_> = selectable()
                .filter(|p| {
                    if pin {
                        pref.pinned_id.as_ref() != Some(&p.id)
                    } else {
                        !p.selected
                    }
                })
                .collect();
            Ok(select(label, &options, |p| paths::route(p))?.map(|index| {
                let path_id = options[index].id.clone();
                if pin {
                    PathAction::Pin { path_id }
                } else {
                    PathAction::Select { path_id }
                }
            }))
        }
        Choice::Check => {
            let mut options = probes(item);
            Ok(select(label, &options, |(label, _)| label.clone())?
                .map(|index| options.swap_remove(index).1))
        }
    }
}

fn probes(item: &ServicePaths) -> Vec<(String, PathAction)> {
    let mode = item.routing.mode;
    let mut options = Vec::new();
    if mode.allows(ConnectionPath::Tcp) {
        options.push(("TCP".into(), PathAction::TryTcp));
        options.push(("TCP · IPv6".into(), PathAction::TryTcp6));
        options.push(("TCP · IPv4".into(), PathAction::TryTcp4));
    }
    if mode.allows(ConnectionPath::Relay) {
        options.push((tr!("link.relay").into(), PathAction::TryRelay));
    }
    if mode.allows(ConnectionPath::Direct) {
        options.push(("UDP · IPv6".into(), PathAction::TryUdp6));
        options.push(("UDP · IPv4".into(), PathAction::TryUdp4));
        if item
            .open_paths
            .iter()
            .any(|p| p.selected && p.route.path == ConnectionPath::Direct)
        {
            options.push((tr!("links.newPort").into(), PathAction::TryUdpNew));
        }
    }
    options.extend(item.open_paths.iter().filter(|p| p.selectable).map(|p| {
        (
            paths::route(p),
            PathAction::Probe {
                path_id: p.id.clone(),
            },
        )
    }));
    options
}
