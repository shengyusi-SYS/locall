import { useTranslation } from 'react-i18next';
import { channelName, formats } from '../i18n';
import { useContext, type ReactNode } from 'react';
import { Anchor, Button, Group, Stack, Text } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import { IconArrowUpRight } from '@tabler/icons-react';
import { nodeQuery } from '../api/queries';
import type { ReceivedService } from '../serviceCatalog';
import { preferLinkEntry } from '../linkMonitor';
import type { EntryActions } from '../components/useEntryActions';
import { ApplicationEntry } from '../components/ApplicationEntry';
import { ServiceTransportTuning } from '../components/ServiceControls';
import { LinkPaths } from '../components/LinkPaths';
import { ServicePanel, ServiceSwitch } from '../components/ServicePanel';
import { ServiceRow, ServiceSection } from '../components/ServiceRow';
import { ErrorNotice, SectionHeader } from '../components/shared';
import { entryAddress, entryClient, entryPresentation, formatEndpoint } from '../servicePresentation';
import { LocalManagement } from '../session';

export function ReceivedServices({ items, selected, inspect, access, issues, refresh, empty }: {
  items: ReceivedService[]; selected?: ReceivedService; inspect: (item: ReceivedService) => void;
  access: EntryActions; issues: Set<string>; refresh: ReactNode; empty: string;
}) {
  const { t } = useTranslation();
  const { data: node } = useQuery(nodeQuery);
  const { actions, joinAction, errorFor } = access;
  return <ServiceSection title={t('entry.remote')} count={items.length} action={refresh}>
    {items.map((item) => {
      const { actionEntry, summary, peerId } = item;
      const grouped = item.peerUnavailable && issues.has(peerId);
      const state = actionEntry && entryPresentation(actionEntry, node);
      return <div key={item.key}>
        <ServiceRow selected={selected?.key === item.key} summary={grouped ? { ...summary, status: '', issue: false } : summary} onClick={() => inspect(item)}>
          {item.disabled ? <Button variant="default" onClick={() => inspect(item)}>{t('common.details')}</Button>
            : !item.entries.length ? item.missing.length > 0 && joinAction(item)
            : !grouped && actionEntry && ((actionEntry.primary && state?.usable) || state?.action) ? actions(item, actionEntry)
              : <Button variant="default" onClick={() => inspect(item)}>{item.entries.length > 1 ? t('entry.view') : t('common.details')}</Button>}
        </ServiceRow>
        {selected !== item && <ErrorNotice error={errorFor(item)} />}
      </div>;
    })}
    {!items.length && !issues.size && <Text c="dimmed" size="sm" className="empty-list">{empty}</Text>}
  </ServiceSection>;
}

export function ReceivedDetails({ selected, access, onClose }: {
  selected: ReceivedService; access: EntryActions; onClose: () => void;
}) {
  const { t } = useTranslation();
  const { data: node } = useQuery(nodeQuery);
  const local = useContext(LocalManagement);
  const { actions, joinAction, errorFor } = access;
  const { connection, entries, remote } = selected;
  const mode = connection?.link_mode ?? remote?.link_mode ?? entries[0]?.link_mode;
  const present = entries.length ? entries.reduce(preferLinkEntry) : undefined;
  const primary = present?.access === 'pairing_required' ? undefined : present;
  const appState = selected.actionEntry && entryPresentation(selected.actionEntry, node);
  const scope = <Anchor component={Link} to={`/devices/${selected.peerId}`} state={{ back: true }} size="sm" className="panel-device">
    {selected.device} <IconArrowUpRight size={15} />
  </Anchor>;

  return <ServicePanel title={selected.summary.name} onClose={onClose} scope={scope}>
    {entries.length > 0 && <ServiceSwitch entry={entries[0]} />}
    {remote?.expires_at != null && <Text size="sm" c="dimmed">{t('sharing.until', { time: formats.dateTime(remote.expires_at) })}</Text>}
    {!selected.adapterId && !entries.length && (selected.disabled || !selected.missing.length) && <Text c="dimmed" size="sm">{selected.summary.status}</Text>}
    {selected.adapterId ? <ApplicationEntry service={selected} title={local ? t('entry.local') : t('entry.on', { device: node?.name ?? t('entry.managed') })}
      issue={appState?.issue} ready={!!appState?.usable}
      actions={selected.actionEntry ? actions(selected, selected.actionEntry, 'service') : joinAction(selected)} />
    : !!selected.entries.length && <section className="panel-surface">
      <SectionHeader title={local ? t('entry.local') : t('entry.on', { device: node?.name ?? t('entry.managed') })} count={selected.entries.length > 1 ? selected.entries.length : undefined} />
      {selected.entries.map((entry) => {
        const state = entryPresentation(entry, node);
        const caption = [entry.endpoint_name, !entry.web_url && entry.protocol.toUpperCase()].filter(Boolean).join(' · ');
        return <Stack className="endpoint-line" key={entry.id} gap="xs">
          <Stack gap={2}>
            {caption && <Text size="xs" c="dimmed">{caption}</Text>}
            <Text className="mono entry-address">{entryAddress(entry)}</Text>
            {state.usable && !state.issue && entryClient(entry) === 'smb' && !entry.listen_addr.endsWith(':445') &&
              <Text size="xs" c="dimmed">{t('entry.smbPort')}</Text>}
            {state.issue && <Text size="xs" c={entry.enabled ? 'orange' : 'dimmed'}>{state.issue}</Text>}
          </Stack>
          <Group gap="xs" wrap="nowrap" className="entry-actions">{actions(selected, entry,
            !selected.disabled && entries.length + selected.missing.length > 1 ? 'port' : 'service')}</Group>
        </Stack>;
      })}
    </section>}
    {!selected.disabled && !selected.adapterId && selected.missing.length > 0 && <section>
      <SectionHeader title={t('entry.new')} action={selected.missing.length > 1 && !selected.entries.length && joinAction(selected)} />
      {selected.missing.map((endpoint) => <Group key={endpoint.id} className="endpoint-line" justify="space-between" wrap="nowrap">
        <div className="row-content">
          <Text size="sm">{endpoint.name && `${endpoint.name} · `}{formatEndpoint(endpoint.port, endpoint.protocol)}</Text>
          {endpoint.state !== 'ready' && <Text size="xs" c="dimmed">{endpoint.state === 'waiting' ? t('entry.waiting') : t('entry.pending')}</Text>}
        </div>
        {joinAction(selected, endpoint.id)}
      </Group>)}
    </section>}
    <ErrorNotice error={errorFor(selected)} />
    {primary && !selected.disabled && node?.runtime === 'running' && <section>
      <SectionHeader title={t('service.connection')} />
      <LinkPaths peer={selected.peerId} service={{ id: selected.serviceId, name: selected.summary.name,
        direction: 'outgoing', mode, entry: primary, connection }}
        endpointName={channelName(selected.adapterId, selected.entries.find(({ endpoint_id }) => endpoint_id === connection?.last_attempt?.endpoint_id)?.endpoint_name) ?? undefined} />
    </section>}
    {primary && primary.access !== 'revoked' && <ServiceTransportTuning key={selected.peerId + selected.serviceId} serviceId={selected.serviceId}
      peerId={selected.peerId} active={!!connection?.active_flows} />}
  </ServicePanel>;
}
