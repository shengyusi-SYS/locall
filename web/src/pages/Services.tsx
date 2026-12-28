import { useTranslation } from 'react-i18next';
import { channelName } from '../i18n';
import { useState } from 'react';
import { Accordion, Button, Group, Select, Stack, Text } from '@mantine/core';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { IconPencil, IconShare, IconTrash } from '@tabler/icons-react';
import { api, read } from '../api/client';
import { adaptersQuery, nodeQuery } from '../api/queries';
import type { ProvidedService, Service } from '../api/types';
import { ServicePanel, ServiceSwitch } from '../components/ServicePanel';
import { ServiceRecipients } from '../components/ServiceRecipients';
import type { LocalService } from '../serviceCatalog';
import { ServiceRow, ServiceSection } from '../components/ServiceRow';
import { ServiceForm, ServiceShareDialog, ServiceTransportTuning } from '../components/ServiceControls';
import { CopyValue, ErrorNotice, FormActions, FormModal, SectionHeader, useCommand, useConfirmation } from '../components/shared';
import { isSharedRuntime } from '../programSelection';
import { adapterVersion, modeLabel, serviceConnection } from '../servicePresentation';

function MapTargetsDialog({ service, pending, onClose }: { service: Service; pending: Service['endpoints']; onClose: () => void }) {
  const { t } = useTranslation();
  const path = { service_id: service.id };
  const candidates = useQuery({ queryKey: ['program-targets', service.id], queryFn: () => read(api.GET('/api/v1/services/{service_id}/program-targets', { params: { path } })) });
  const [choices, setChoices] = useState<Record<string, string | null>>({});
  const available = candidates.data ?? [];
  const endpointPorts = pending.map(({ target }) => target);
  const label = (target: string, addresses: string[]) => {
    const port = target.split(':').at(-1)!;
    return addresses.some((other) => other !== target && other.split(':').at(-1) === port) ? target : port;
  };
  const mappings = pending.flatMap(({ id }) => {
    const target = choices[id];
    return target ? [{ endpoint_id: id, target }] : [];
  });
  const save = useCommand(() => read(api.PUT('/api/v1/services/{service_id}/program-targets', { params: { path }, body: { mappings } })), onClose);
  return <FormModal title={t('service.newPorts')} opened onClose={onClose} submitting={save.isPending}>
    <form onSubmit={(event) => { event.preventDefault(); if (mappings.length && !save.isPending) save.mutate(undefined); }}>
      <Stack>
        {pending.map((endpoint) => <Group key={endpoint.id} align="end" wrap="nowrap" justify="space-between">
          <div className="row-content">
            <Text size="sm" fw={500}>{endpoint.name || (endpoint.web_url ? t('service.web') : t('service.previousPort'))}</Text>
            <Text className="mono" size="xs" c="dimmed">{label(endpoint.target, endpointPorts)}</Text>
          </div>
          <Select className="row-content" aria-label={t('service.newTarget', { port: endpoint.target })} placeholder={t('service.selectPort')} clearable
            data={available.filter((target) => !Object.entries(choices).some(([id, value]) => id !== endpoint.id && value === target))
              .map((target) => ({ value: target, label: label(target, available) }))}
            value={choices[endpoint.id] ?? null} onChange={(value) => setChoices({ ...choices, [endpoint.id]: value })} />
        </Group>)}
        {!candidates.isPending && !candidates.error && !candidates.data?.length && <Text size="sm" c="dimmed">{t('service.noPorts')}</Text>}
        <ErrorNotice error={candidates.error ?? save.error} />
        <FormActions label={t('service.confirmPort')} disabled={!mappings.length} loading={save.isPending} onCancel={onClose} />
      </Stack>
    </form>
  </FormModal>;
}

export function ProvidedServices({ items, title, selected, onView }: {
  items: LocalService[]; title: string; selected?: string; onView: (id: string) => void;
}) {
  const { t } = useTranslation();
  const icons = useQuery({ queryKey: ['service-icons'], queryFn: () => read(api.GET('/api/v1/service-icons')),
    enabled: items.some(({ service }) => service.program), staleTime: 60_000 });
  const [sharing, setSharing] = useState<string>();
  const [mapping, setMapping] = useState<string>();
  const mapped = items.find(({ service }) => service.id === mapping)?.service;
  return <ServiceSection title={title} count={items.length} provided>
    {items.map(({ service, summary, action }) => {
      const icon = service.program && !isSharedRuntime(service.program.executable) ? icons.data?.[service.id] : undefined;
      const view = () => onView(service.id);
      return <ServiceRow key={service.id} selected={service.id === selected} summary={summary} program={Boolean(service.program)} icon={icon} onClick={view}>
        {service.enabled === false ? <Button variant="default" onClick={view}>{t('common.details')}</Button>
          : action === 'mapping' ? <Button variant="light" color="orange" onClick={() => setMapping(service.id)}>{t('service.confirmPort')}</Button>
          : <Button variant="default" onClick={() => setSharing(service.id)} leftSection={<IconShare size={16} />}
            aria-label={t('sharing.title', { name: service.name })}>{t('sharing.share')}</Button>}
      </ServiceRow>;
    })}
    {sharing && <ServiceShareDialog serviceId={sharing} onClose={() => setSharing(undefined)} />}
    {mapped && <MapTargetsDialog service={mapped} pending={mapped.endpoints.filter((item) => item.state === 'needs_mapping')}
      onClose={() => setMapping(undefined)} />}
  </ServiceSection>;
}

export function ServiceDetails({ service, peer, onClose }: {
  service: ProvidedService; peer?: string | null; onClose: () => void;
}) {
  const { t } = useTranslation();
  const { data: node } = useQuery(nodeQuery);
  const adapters = useQuery({ ...adaptersQuery, enabled: !!service.adapter });
  const template = adapters.data?.find((item) => item.digest === service.adapter?.digest);
  const showProtocol = service.endpoints.some((item) => item.protocol === 'udp');
  const enabled = service.enabled !== false;
  const waiting = service.endpoints.every((item) => item.state === 'waiting');
  const client = useQueryClient();
  const revoke = useConfirmation();
  const [form, setForm] = useState<'mapping' | 'edit'>();
  const back = () => setForm(undefined);
  const pending = service.endpoints.filter((item) => item.state === 'needs_mapping');
  const active = service.shared_with.some(({ peer_id }) => !!serviceConnection(node, 'incoming', peer_id, service.id)?.active_flows);
  const targets = service.endpoints.length > 1;
  const addresses = <>
    {service.program && <Text className="mono" size="xs" c="dimmed" mb="xs">{service.program.executable}</Text>}
    {template && <Text size="sm" c="dimmed" mb="xs">{template.name} · {adapterVersion(template)}</Text>}
    {enabled && waiting && <Text size="sm" c="dimmed">{t('service.waiting')}</Text>}
    {service.endpoints.map((item) => <Group className="endpoint-line" key={item.id} justify="space-between" gap="xs">
      {(item.name || showProtocol) && <Text size="sm">{[channelName(template?.id, item.name), showProtocol && item.protocol.toUpperCase()].filter(Boolean).join(' · ')}</Text>}
      <CopyValue value={item.web_url || item.target} />
      {enabled && !waiting && item.state !== 'ready' && <Text size="xs" c="orange">{item.state === 'waiting' ? t('service.waiting') : t('common.pending')}</Text>}
    </Group>)}
  </>;
  return <ServicePanel title={service.name} onClose={onClose} scope={<Text c="dimmed" size="sm">{t('service.local')}</Text>}>
    <ServiceSwitch service={service} />
    <section className="panel-surface">
      <SectionHeader title={t('service.targets')} action={<Button variant="subtle" leftSection={<IconPencil size={16} />} onClick={() => setForm('edit')}>{t('service.edit')}</Button>} />
      {targets ? <Accordion variant="filled">
        <Accordion.Item value="targets">
          <Accordion.Control>{t(service.adapter ? 'service.channels' : 'catalog.ports', { count: service.endpoints.length })}</Accordion.Control>
          <Accordion.Panel>{addresses}</Accordion.Panel>
        </Accordion.Item>
      </Accordion> : addresses}
      {enabled && pending.length > 0 && <Button variant="light" mt="sm" onClick={() => setForm('mapping')}>{t('service.confirmPort')}</Button>}
    </section>
    <ServiceRecipients service={service} peer={peer} adapter={template?.id} />
    <section>
      <SectionHeader title={t('service.connection')} action={<Text size="sm" c="dimmed">{modeLabel(service.link_mode, service.parallel)}</Text>} />
      <ServiceTransportTuning serviceId={service.id} active={active} />
    </section>
    <Group justify="flex-end"><Button variant="subtle" color="red" leftSection={<IconTrash size={15} />} onClick={() => revoke.confirm({
      title: t('service.deleteTitle', { name: service.name }), description: service.shared_with.length ? t('service.deleteMessage') : undefined,
      label: t('service.delete'), action: async () => {
        await read(api.DELETE('/api/v1/services/{service_id}', { params: { path: { service_id: service.id } } }));
        onClose();
      },
    })}>{t('service.delete')}</Button></Group>
    {form === 'edit' && <ServiceForm service={service} onClose={back}
      programIcon={client.getQueryData<Record<string, string>>(['service-icons'])?.[service.id]} />}
    {form === 'mapping' && <MapTargetsDialog service={service} pending={pending} onClose={back} />}
    {revoke.dialog}
  </ServicePanel>;
}
