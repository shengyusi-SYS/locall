import './Workspace.css';
import { useTranslation } from 'react-i18next';
import { useContext, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ActionIcon, Button, Group, Stack, Text, TextInput, Title, Tooltip } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import { Link, useLocation, useNavigate, useSearchParams } from 'react-router-dom';
import {
  IconDeviceDesktopPlus, IconInfoCircle, IconPlus,
  IconRefresh, IconSearch, IconX,
} from '@tabler/icons-react';
import { businessErrorText } from '../api/client';
import { devicesQuery, entriesQuery, nodeQuery, pairingsQuery, servicesQuery, useRemoteDirectory } from '../api/queries';
import { DevicePicker, DeviceRail } from '../components/DevicePicker';
import { ServiceForm, ServiceShareDialog } from '../components/ServiceControls';
import { ErrorNotice, LoadingRows, shortId } from '../components/shared';
import { useInvitationInput } from '../invitationInput';
import { pairingTask } from '../pairingTask';
import { controlRequestError, deviceOptions } from '../deviceNames';
import { serviceCatalog } from '../serviceCatalog';
import { pendingSharesQuery, unfinishedShares, type PendingShare } from '../shareService';
import { LocalManagement } from '../session';
import { useEntryActions } from '../components/useEntryActions';
import { ReceivedDetails, ReceivedServices } from './Entries';
import { ProvidedServices, ServiceDetails } from './Services';

type Position = { url: string; scroll: number; search: string };
const interval = 5000;

export function WorkspacePage({ position, controls }: { position: Position; controls: ReactNode }) {
  const { t } = useTranslation();
  const local = useContext(LocalManagement);
  const { data: node } = useQuery(nodeQuery);
  const running = node?.runtime === 'running';
  const entries = useQuery({ ...entriesQuery, refetchInterval: interval });
  const devices = useQuery({ ...devicesQuery, refetchInterval: interval });
  const services = useQuery({ ...servicesQuery, refetchInterval: interval });
  const { data: unfinished = [] } = useQuery(pendingSharesQuery(node?.device_id));
  const pairings = useQuery({ ...pairingsQuery({ pending: true }), refetchInterval: interval });
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  useInvitationInput((state) => navigate('/pair', { state }));
  const pane = useRef<HTMLDivElement>(null);
  const [adding, setAdding] = useState<{ retry?: PendingShare[] }>();
  const location = useLocation();
  const url = '/' + location.search;
  const [search, setSearch] = useState(position.url === url ? position.search : '');
  const [searchOpen, setSearchOpen] = useState(Boolean(search));
  const searching = Boolean(search.trim());
  const peers = deviceOptions(devices.data ?? [], node?.connections);
  const options = peers.filter(({ device }) => !device.guest);
  const current = options.find((option) => option.value === params.get('peer'));
  const peer = current?.value;
  const { remote, refresh } = useRemoteDirectory(peer, !!peers.length, interval);
  const pending = pairings.data ?? [];
  const { received, provided, catalog } = serviceCatalog({
    entries: entries.data ?? [], services: services.data ?? [], remote: peers.length ? remote.data ?? [] : [],
    devices: peers, node, peer, search,
  });
  const loaded = [entries, services, devices, pairings].every(({ isSuccess }) => isSuccess);
  const firstRun = loaded && !entries.data?.length && !devices.data?.length && !services.data?.length && !pending.length;
  const service = services.data?.find((item) => item.id === params.get('service'));
  const selected = catalog.find((item) => item.key === params.get('received'));
  const hasPanel = params.has('received') || params.has('service');
  const scope = () => new URLSearchParams(peer ? { peer } : {});
  const open = (detail: { received: string } | { service: string }) => {
    const next = scope();
    for (const [key, id] of Object.entries(detail)) next.set(key, id);
    setParams(next, { replace: hasPanel, state: { fromList: !hasPanel || location.state?.fromList } });
  };
  const close = () => {
    if (location.state?.fromList) navigate(-1);
    else setParams(scope(), { replace: true });
  };
  const access = useEntryActions((received) => open({ received }));
  const picker = {
    options, current, running,
    onSelect: (id?: string) => {
      if (peer === id && !hasPanel) return;
      setParams(id ? { peer: id } : {}, { replace: true });
      setSearch('');
      setSearchOpen(false);
      position.scroll = 0;
      pane.current?.scrollTo({ top: 0 });
      refresh.reset();
    },
  };
  useLayoutEffect(() => {
    if (pane.current && position.url === url) pane.current.scrollTop = position.scroll;
    else position.scroll = 0;
  }, [position, firstRun]);
  useLayoutEffect(() => {
    position.url = url;
    position.search = search;
  }, [position, url, search]);
  const error = entries.error ?? services.error ?? devices.error ?? pairings.error ?? remote.error ?? refresh.error;
  const affected = peers.filter(({ value, connection }) => running && (peer ? peer === value && connection?.last_error
    : received.filter((item) => item.peerId === value && item.peerUnavailable).length > 1));
  const issues = new Set(affected.map((item) => item.value));
  const loading = entries.isPending || services.isPending || devices.isPending || (remote.isLoading && !received.length);
  const empty = !received.length && !provided.length;
  const add = () => setAdding({});

  return <div className="workspace" data-first={firstRun || undefined} data-panel={Boolean(selected || service) || undefined}>
    <aside className="workspace-sidebar">
      <Link to="/" className="header-brand" aria-label={t('nav.workspace')} onClick={() => picker.onSelect()}>
        <img className="brand-mark" src="/locall.svg" alt="" />Locall
      </Link>
      {!firstRun && <DeviceRail {...picker} />}
      {controls}
    </aside>
    {firstRun ? <div className="first-use">
      <Stack align="center" gap="xl">
        <Title order={1}>{t('workspace.title')}</Title>
        <Group gap="sm" justify="center">
          <Button component={Link} to="/pair" variant="default" leftSection={<IconDeviceDesktopPlus size={19} />}>{t('workspace.receive')}</Button>
          <Button onClick={add} leftSection={<IconPlus size={18} />}>{t('service.share')}</Button>
        </Group>
      </Stack>
    </div> : <div className="workspace-main">
      <div className="workspace-toolbar" data-search={searchOpen || undefined}>
        <div className="workspace-scope" data-picker={options.length > 0 || undefined}>
          <Title order={1} title={current?.label}>{current?.label ?? t('workspace.all')}</Title>
          {options.length > 0 && <DevicePicker {...picker} />}
          {peer ? <ActionIcon component={Link} to={`/devices/${peer}`} aria-label={t('device.details')} variant="subtle" color="gray"><IconInfoCircle size={19} /></ActionIcon>
            : !options.length && <ActionIcon className="pair-compact" component={Link} to="/pair" aria-label={t('device.pair')} variant="subtle" color="gray"><IconDeviceDesktopPlus size={20} /></ActionIcon>}
        </div>
        <TextInput type="search" className="service-search" aria-label={t('workspace.search')} placeholder={t('workspace.query')} value={search}
          leftSection={<IconSearch size={17} />} onChange={(e) => setSearch(e.currentTarget.value)}
          onKeyDown={(e) => { if (e.key === 'Escape') { setSearch(''); setSearchOpen(false); } }}
          rightSection={searching && <ActionIcon aria-label={t('workspace.clear')} variant="subtle" color="gray" onClick={() => setSearch('')}><IconX size={15} /></ActionIcon>} />
        <ActionIcon className="search-compact" variant="subtle" color="gray" aria-label={searchOpen ? t('workspace.close') : t('workspace.search')}
          onClick={() => {
            if (searchOpen) setSearch('');
            else requestAnimationFrame(() => document.querySelector<HTMLInputElement>('.service-search input')?.focus());
            setSearchOpen(!searchOpen);
          }}>{searchOpen ? <IconX size={20} /> : <IconSearch size={20} />}</ActionIcon>
        <Button onClick={add} className="share-action" aria-label={t('service.share')} leftSection={<IconPlus size={17} />}><span className="share-full">{t('service.share')}</span><span className="share-short">{t('common.share')}</span></Button>
      </div>
      <div className="workspace-scroll" ref={pane} onScroll={(e) => { position.scroll = e.currentTarget.scrollTop; }}>
        {unfinished.length > 0 && services.data?.map((item) => {
          const retry = unfinishedShares(unfinished, item, options, peer);
          if (!retry.length) return null;
          const names = options.filter(({ value }) => retry.some(({ peerId }) => peerId === value)).map(({ label }) => label);
          return <Group key={item.id} className="pending-connection" justify="space-between" wrap="nowrap">
            <div className="row-content">
              <Text size="sm" fw={600}>{item.name}</Text>
              <Text size="xs" c="dimmed">{t('form.failed', { device: names.join(t('common.separator')) })}</Text>
            </div>
            <Button variant="light" onClick={() => setAdding({ retry })}>{t('common.continue')}</Button>
          </Group>;
        })}
        {pending.filter((item) => !peer || item.peer_id === peer).map((pairing) => {
          const device = options.find((option) => option.value === pairing.peer_id)?.label ?? pairing.peer_name ?? shortId(pairing.peer_id);
          const task = pairingTask(pairing);
          return <Group key={pairing.id} className="pending-connection" justify="space-between" wrap="nowrap">
            <div className="row-content">
              <Text size="sm" fw={600}>{device}</Text>
              <Text size="xs" c="dimmed">{task.status}</Text>
            </div>
            <Button component={Link} to={`/pair/${pairing.id}`} state={{ back: true }} variant="light">
              {task.waiting ? t('common.view') : t('common.continue')}
            </Button>
          </Group>;
        })}
        {hasPanel && !selected && !service && !loading && !error && <Group className="device-issue" justify="space-between">
          <Text size="sm">{t('workspace.unavailable')}</Text>
          <Button variant="subtle" onClick={close}>{t('common.closeDetails')}</Button>
        </Group>}
        <ErrorNotice error={error} />
        {affected.map(({ value, label, connection }) => <Group key={value} className="device-issue" wrap="nowrap">
          <Text className="row-content" size="sm" c="orange">{label} · {connection?.state === 'degraded'
            ? controlRequestError(connection.last_error?.code)
            : connection?.last_error ? businessErrorText(connection.last_error) : t('status.reconnecting')}</Text>
          <Button variant="subtle" loading={refresh.isPending && refresh.variables === value} onClick={() => refresh.mutate(value)}>{t('common.retry')}</Button>
        </Group>)}
        {loading && empty ? <LoadingRows /> : searching && empty ? <Text className="empty-results" c="dimmed">{t('workspace.noMatches')}</Text> : <>
          {(received.length > 0 || !searching && (!provided.length || peers.length > 0)) && <ReceivedServices
            items={received} selected={selected} issues={issues} access={access} inspect={(item) => open({ received: item.key })}
            refresh={running && !!peers.length && !issues.size && <Tooltip label={peer ? t('workspace.refreshDevice') : t('workspace.refreshAll')}>
              <ActionIcon aria-label={t('workspace.refresh')} variant="subtle" color="gray" loading={refresh.isPending} onClick={() => refresh.mutate(peer)}><IconRefresh size={16} /></ActionIcon>
            </Tooltip>}
            empty={!peers.length ? t('workspace.pairHint') : peer && current?.connection?.directory_ready ? t('workspace.noShares') : node?.runtime === 'waiting' ? t('status.waiting') : !running ? t('workspace.startHint') : remote.isFetching && !remote.data ? t('workspace.syncing') : peer ? t('workspace.empty') : t('workspace.syncHint')} />}
          {provided.length > 0 && <ProvidedServices items={provided} selected={service?.id}
            title={peer ? t('service.shareWithPeer') : local ? t('service.local') : t('service.from', { device: node?.name ?? t('node.managed') })} onView={(id) => open({ service: id })} />}
        </>}
      </div>
    </div>}
    {access.dialogs}
    {selected && <ReceivedDetails selected={selected} access={access} key={selected.key} onClose={close} />}
    {service && <ServiceDetails service={service} peer={peer} key={service.id} onClose={close} />}
    {adding?.retry ? <ServiceShareDialog serviceId={adding.retry[0].serviceId} retry={adding.retry} onClose={() => setAdding(undefined)} />
      : adding && <ServiceForm peerId={peer} onClose={() => setAdding(undefined)}
      onCreated={(destination) => {
        setAdding(undefined);
        setSearch('');
        setSearchOpen(false);
        navigate(destination, { replace: destination.startsWith('/?') });
      }} />}
  </div>;
}
