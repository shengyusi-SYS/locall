import { useTranslation } from 'react-i18next';
import { channelName, t, formats } from '../i18n';
import { useState } from 'react';
import { Accordion, ActionIcon, Button, Group, NumberInput, Select, Stack, Text } from '@mantine/core';
import { useQuery } from '@tanstack/react-query';
import { IconRefresh } from '@tabler/icons-react';
import { Link } from 'react-router-dom';
import { api, read } from '../api/client';
import { adaptersQuery } from '../api/queries';
import type { AdapterPackage, InstalledAdapter, Service } from '../api/types';
import { adapterVersion } from '../servicePresentation';
import { ErrorNotice, LoadingRows } from './shared';

type Template = AdapterPackage | InstalledAdapter;

function capabilities(adapter: Template) {
  const roles = [adapter.provider_script && t('adapter.provider'), adapter.client_script && t('adapter.client')].filter(Boolean);
  const discovery = adapter.id === 'sunshine' ? t('adapter.moonlight') : adapter.discovery && t('adapter.discovery', { type: adapter.discovery });
  return [discovery, roles.length && t('adapter.inspect', { roles: formats.and(roles.filter((role): role is string => Boolean(role))) })].filter(Boolean).join(' · ');
}

function channelTarget(channel: Template['channels'][number], port: number) {
  const priority = channel.priority === 'interactive' ? t('adapter.interactive') : channel.priority === 'media' ? t('adapter.media') : '';
  return [`${channel.protocol.toUpperCase()} ${port + (channel.offset ?? 0)}`, channel.reliable && t('adapter.reliable'), priority].filter(Boolean).join(' · ');
}

export function AdapterPreview({ adapter, port = adapter.base_port, previous, expanded = false }: {
  adapter: Template;
  port?: number;
  previous?: { adapter: InstalledAdapter; port: number };
  expanded?: boolean;
}) {
  const { t } = useTranslation();
  const capabilitiesNow = capabilities(adapter);
  const capabilitiesBefore = previous && capabilities(previous.adapter);
  const udp = adapter.channels.filter((channel) => channel.protocol === 'udp').length;
  const tcp = adapter.channels.length - udp;
  const summary = [tcp && t('adapter.tcp', { count: tcp }), udp && t('adapter.udp', { count: udp })].filter(Boolean).join(' · ');
  const removed = previous?.adapter.channels.filter((old) => !adapter.channels.some(({ key }) => key === old.key));
  return <Stack gap="xs">
    <Accordion variant="filled" defaultValue={expanded || previous ? 'channels' : null}>
      <Accordion.Item value="channels">
        <Accordion.Control>{t('adapter.channels', { summary })}</Accordion.Control>
        <Accordion.Panel>
          {adapter.channels.map((item) => {
            const old = previous?.adapter.channels.find(({ key }) => key === item.key);
            const prior = old && previous && channelTarget(old, previous.port);
            const target = channelTarget(item, port);
            return <Group key={item.key} gap="xs" justify="space-between" py={4}>
              <Text size="sm" className="row-content">{channelName(adapter.id, item.name)}</Text>
              <Text size="xs" className="mono" c={previous && prior !== target ? 'blue' : 'dimmed'}>
                {previous && prior !== target ? prior ? `${prior} → ${target}` : t('adapter.added', { target }) : target}
              </Text>
            </Group>;
          })}
          {removed?.map(({ name, key }) => <Text key={key} size="sm" c="orange">{t('adapter.removed', { name: channelName(previous?.adapter.id, name) })}</Text>)}
          {capabilitiesNow && !adapter.provider_script && !adapter.client_script && !previous &&
            <Text size="xs" c="dimmed" mt="xs">{capabilitiesNow}</Text>}
        </Accordion.Panel>
      </Accordion.Item>
    </Accordion>
    {previous && capabilitiesBefore !== capabilitiesNow
      ? <Text size="sm">{capabilitiesBefore || t('adapter.basic')} → {capabilitiesNow || t('adapter.basic')}</Text>
      : (adapter.provider_script || adapter.client_script) && <Text size="sm" c="dimmed">{capabilitiesNow}</Text>}
  </Stack>;
}

export function useApplicationTemplate(enabled: boolean, service?: Service, desktop?: boolean, initialDigest?: string) {
  const { t } = useTranslation();
  const packages = useQuery({ ...adaptersQuery, enabled });
  const [digest, setDigest] = useState(initialDigest ?? service?.adapter?.digest);
  const [port, setPort] = useState<number | string | undefined>(service?.adapter?.base_port);
  const [manual, setManual] = useState(false);
  const original = packages.data?.find((item) => item.digest === service?.adapter?.digest);
  const options = packages.data?.filter((item) => original ? item.id === original.id : desktop || item.id !== 'sunshine') ?? [];
  const selected = digest ? options.find((item) => item.digest === digest) : options[0];
  const discovery = useQuery({
    queryKey: ['adapter-instances', selected?.digest],
    queryFn: () => read(api.GET('/api/v1/adapters/{digest}/instances', { params: { path: { digest: selected!.digest } } })),
    enabled: enabled && !!selected?.discovery, refetchOnWindowFocus: false, retry: false,
  });
  if (!enabled) return {};
  if (packages.isPending) return { fields: <LoadingRows /> };
  if (packages.error) return { fields: <ErrorNotice error={packages.error} /> };
  if (!selected) return { fields: <Group justify="space-between">
    <Text size="sm" c="dimmed">{digest ? t('adapter.gone') : desktop === false ? t('adapter.host') : t('adapter.noTemplates')}</Text>
    <Button component={Link} to="/settings?view=adapters" state={{ back: true }} variant="light">{t('adapter.manage')}</Button>
  </Group> };

  const instances = discovery.data ?? [];
  const choose = instances.length > 1 && port == null && !manual;
  const activePort = Number(port ?? (instances.length === 1 ? instances[0].port : selected.base_port));
  const match = instances.find((item) => item.port === activePort);
  const manualInput = manual || !instances.length || (!match && !choose);
  const invalid = selected.channels.some((item) => {
    const target = activePort + (item.offset ?? 0);
    return target < 1 || target > 65535;
  });
  const updating = original && original.digest !== selected.digest;
  const previous = original && service?.adapter && (updating || activePort !== service.adapter.base_port)
    ? { adapter: original, port: service.adapter.base_port } : undefined;
  const select = (value: string | null) => {
    if (!value) return;
    setDigest(value);
    setPort(service?.adapter?.base_port);
    setManual(false);
  };
  const pick = (value: string | null) => {
    if (value === 'manual') {
      setManual(true);
      setPort(activePort);
    } else if (value) {
      setPort(Number(value));
      setManual(false);
    }
  };
  const waiting = discovery.isLoading && port == null;
  const portInput = <NumberInput className="row-content" label={selected.id === 'sunshine' ? t('adapter.sunshine') : t('adapter.base')}
    value={waiting ? '' : activePort || ''} placeholder={waiting ? t('adapter.searching') : String(selected.base_port)}
    onChange={(value) => { setPort(value); setManual(true); }} allowNegative={false} allowDecimal={false} />;
  const fields = <Stack gap="sm">
    {options.length > 1 ? <Select label={service ? t('adapter.version') : t('adapter.app')} value={selected.digest}
      onChange={select} searchable={options.length > 6} withCheckIcon={false}
      data={options.map((item) => ({
        value: item.digest, label: [item.name, adapterVersion(item), item.digest === original?.digest && t('adapter.current')].filter(Boolean).join(' · '),
      }))} /> : <Group gap="xs"><Text fw={600}>{selected.name}</Text>
        {!selected.builtin && <Text size="xs" c="dimmed">{adapterVersion(selected)}</Text>}</Group>}
    {updating && <Text size="sm" c="dimmed">{t('adapter.using', { version: adapterVersion(original) })}</Text>}
    <Group wrap="nowrap" gap="xs" align="end">
      {instances.length ? <Select label={t('adapter.local')} className="row-content" placeholder={t('adapter.choose')}
        value={manualInput ? 'manual' : choose ? null : String(activePort)} onChange={pick}
        data={[...instances.map((item) => ({ value: String(item.port), label: `${item.name} · ${item.port}` })),
          { value: 'manual', label: t('adapter.manual') }]} /> : portInput}
      {selected.discovery && <ActionIcon aria-label={t('adapter.refresh')} variant="subtle" loading={discovery.isFetching}
        onClick={() => void discovery.refetch()}><IconRefresh size={18} /></ActionIcon>}
    </Group>
    {Boolean(instances.length && manualInput) && portInput}
    {selected.discovery && !instances.length && !discovery.isFetching &&
      <Text size="xs" c="dimmed">{t(discovery.isError ? 'adapter.searchFailed' : 'adapter.notFound')}</Text>}
    {invalid ? <Text size="sm" c="red" role="alert">{t('adapter.outOfRange')}</Text>
      : !waiting && !choose && <AdapterPreview key={`${selected.digest}:${!!previous}`} adapter={selected} port={activePort} previous={previous} />}
  </Stack>;
  return { fields, updating, hasInstance: !waiting && !choose,
    selection: invalid || waiting || choose ? undefined : { adapter: selected, port: activePort } };
}
