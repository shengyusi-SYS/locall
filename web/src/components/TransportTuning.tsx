import { useTranslation } from 'react-i18next';
import { t } from '../i18n';
import { Accordion, Button, Group, NumberInput, Select, SegmentedControl, SimpleGrid, Stack, Switch, Text } from '@mantine/core';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { api, read } from '../api/client';
import { nodeQuery, replaceSnapshot } from '../api/queries';
import { ErrorNotice } from './shared';
import type { components } from '../api/schema';
import { automaticTransport } from '../networkDraft';
import { congestionLabels } from '../servicePresentation';

type Transport = components['schemas']['TransportSettings'];
type Overrides = components['schemas']['ServiceTuning'];
type ReliableKey = 'tcp_congestion' | 'relay_congestion';
const carriers = [['tcp_congestion', 'link.tcp'], ['relay_congestion', 'link.relay']] as const;
const windows = [
  ['stream_window_mib', 'tuning.stream'],
  ['receive_window_mib', 'tuning.receive'],
  ['send_window_mib', 'tuning.send'],
] as const;
const targets = [['upload_mbps', 'tuning.upload'], ['download_mbps', 'tuning.download']] as const;
const algorithms = () => (Object.keys(congestionLabels) as Transport['congestion'][]).map((value) => ({ value, label: congestionLabels[value] }));

function summary(value: Transport, detailed = false) {
  const mode = congestionLabels[value.congestion];
  if (carriers.every(([key]) => value[key] === 'auto' || value[key] === value.congestion)) return mode;
  if (!detailed) return t('common.custom');
  return `UDP ${mode} · TCP ${congestionLabels[value.tcp_congestion]} · ${t('link.relay')} ${congestionLabels[value.relay_congestion]}`;
}

function CarrierFields({ value, defaults, disabled, onChange }: {
  value: Overrides; defaults?: Transport; disabled: boolean;
  onChange: (key: ReliableKey, mode: Transport[ReliableKey] | null) => void;
}) {
  const { t } = useTranslation();
  const modes = (['auto', 'bbr3', 'cubic'] as const).map(value => ({ value, label: congestionLabels[value] }));
  return <SimpleGrid type="container" cols={{ base: 1, '21em': 2 }} spacing="xs">
    {carriers.map(([key, label]) => <Select key={key} label={t(label)} allowDeselect={false} disabled={disabled}
      value={value[key] ?? 'inherit'}
      data={defaults ? [{ value: 'inherit', label: t('tuning.global', { value: congestionLabels[defaults[key]] }) }, ...modes] : modes}
      onChange={v => onChange(key, modes.find(m => m.value === v)?.value ?? null)} />)}
  </SimpleGrid>;
}

export function TransportTuning({ value, active, disabled, onChange }: {
  value: Transport; active?: Transport | null; disabled: boolean; onChange: (value: Transport) => void;
}) {
  const { t } = useTranslation();
  const input = ([key, label]: (typeof windows | typeof targets)[number]) =>
    <NumberInput key={key} label={t(label)} placeholder={t('common.auto')} min={1} max={4294967295} hideControls allowDecimal={false}
      disabled={disabled} value={value[key] || ''} onChange={(amount) => onChange({ ...value, [key]: Number(amount) })} />;
  return <Accordion variant="filled" styles={{ control: { paddingInline: 0 }, content: { paddingInline: 0 } }}>
    <Accordion.Item value="transport">
      <Accordion.Control><Group justify="space-between" gap="xs" pr="xs">
        {t('tuning.title')}<Text component="span" size="xs" c="dimmed">{summary(value)}</Text>
      </Group></Accordion.Control>
      <Accordion.Panel><Stack gap="md">
        <Stack gap={6}>
          <Text size="sm" fw={500}>{t('tuning.congestion')}</Text>
          <SegmentedControl fullWidth size="xs" aria-label={t('tuning.congestion')} disabled={disabled} value={value.congestion}
            data={algorithms()} onChange={(congestion) => onChange({ ...value, congestion })} />
        </Stack>
        {value.congestion === 'brutal' && <Stack gap="xs">
          <Text size="sm" fw={500}>{t('tuning.perLink')}</Text>
          <SimpleGrid cols={2} spacing="xs">{targets.map(input)}</SimpleGrid>
          <Text size="xs" c="dimmed">{t('tuning.negotiation')}</Text>
          <Switch label={t('tuning.loss')} description={t('tuning.compensate')} checked={value.loss_compensation}
            disabled={disabled} onChange={(event) => onChange({ ...value, loss_compensation: event.currentTarget.checked })} />
        </Stack>}
        <CarrierFields value={value} disabled={disabled}
          onChange={(key, mode) => onChange({ ...value, [key]: mode ?? 'auto' })} />
        <Stack gap={6}>
          <Text size="sm" fw={500}>{t('tuning.windows')}</Text>
          <SimpleGrid cols={3} spacing="xs">{windows.map(input)}</SimpleGrid>
        </Stack>
        <Group justify="space-between" gap="xs">
          {active && <Text size="xs" c="dimmed">{t('tuning.active', { algorithm: summary(active, true), windows: windows.map(([key]) => active[key]).join('/') })}</Text>}
          <Button size="compact-xs" variant="subtle" disabled={disabled} onClick={() => onChange(automaticTransport)}>{t('common.reset')}</Button>
        </Group>
      </Stack></Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}

const inheritAll = {
  congestion: null, tcp_congestion: null, relay_congestion: null,
  upload_mbps: null, download_mbps: null, loss_compensation: null,
} satisfies Required<Overrides>;

export function ServiceTransportTuning({ serviceId, peerId, active }: {
  serviceId: string; peerId?: string; active: boolean;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [open, setOpen] = useState(false);
  const [patch, setPatch] = useState<Overrides>({});
  const params = { path: { service_id: serviceId }, query: { peer_id: peerId } };
  const queryKey = ['service-transport', serviceId, peerId];
  const { data, error } = useQuery({
    queryKey, queryFn: () => read(api.GET('/api/v1/services/{service_id}/transport', { params })),
    refetchInterval: open ? 5000 : false,
  });
  const save = useMutation({
    mutationFn: (body: Overrides) => read(api.PATCH('/api/v1/services/{service_id}/transport', { params, body })),
    onSuccess: async (value) => {
      await replaceSnapshot(client, queryKey, value);
      setPatch({});
      setOpen(false);
      void client.invalidateQueries({ queryKey: nodeQuery.queryKey });
    },
  });
  if (!data) return error ? <ErrorNotice error={error} /> : null;
  const { overrides, defaults, effective } = data;
  const draft = { ...overrides, ...patch };
  const algorithm = draft.congestion ?? defaults.congestion;
  const dirty = (Object.keys(patch) as (keyof Overrides)[]).some((key) => patch[key] !== (overrides[key] ?? null));
  const custom = Object.values(draft).some((v) => v != null);
  const status = Object.keys(overrides).length ? summary(effective) : t('tuning.global', { value: summary(defaults) });
  return <Accordion variant="filled" value={open ? 'transport' : null} onChange={(v) => setOpen(!!v)}>
    <Accordion.Item value="transport">
      <Accordion.Control><Group justify="space-between" gap="xs" pr="xs">
        <Text component="span" fw={600} size="sm">{t('tuning.title')}</Text>
        <Text component="span" size="xs" c="dimmed">{dirty ? t('tuning.unsaved') : status}</Text>
      </Group></Accordion.Control>
      <Accordion.Panel><Stack gap="md">
        <Select label={t('tuning.congestion')} allowDeselect={false} disabled={save.isPending}
          value={draft.congestion ?? 'inherit'} onChange={(v) => setPatch({ ...patch,
            congestion: algorithms().find((a) => a.value === v)?.value ?? null })}
          data={[{ value: 'inherit', label: t('tuning.global', { value: congestionLabels[defaults.congestion] }) }, ...algorithms()]} />
        {algorithm === 'brutal' && <>
          <SimpleGrid cols={2} spacing="xs">
            {targets.map(([key, label]) => <NumberInput key={key} label={t(label)} suffix=" Mbps" hideControls
              min={0} max={4294967295} allowDecimal={false} disabled={save.isPending}
              placeholder={t('tuning.inherit') + (defaults[key] ? defaults[key] + ' Mbps' : t('common.auto'))}
              value={draft[key] ?? ''} onChange={(v) => setPatch({ ...patch, [key]: v === '' ? null : Number(v) })} />)}
          </SimpleGrid>
          <Stack gap={5}>
            <Text size="sm" fw={500}>{t('tuning.loss')}</Text>
            <SegmentedControl size="xs" fullWidth disabled={save.isPending} aria-label={t('tuning.loss')}
              value={String(draft.loss_compensation ?? 'inherit')}
              data={[{ value: 'inherit', label: t('tuning.inherited', { value: defaults.loss_compensation ? t('tuning.on') : t('tuning.off') }) },
                { value: 'true', label: t('common.on') }, { value: 'false', label: t('common.off') }]}
              onChange={(v) => setPatch({ ...patch, loss_compensation: v === 'inherit' ? null : v === 'true' })} />
          </Stack>
          <Text size="xs" c="dimmed">{t('tuning.hint')}</Text>
        </>}
        <CarrierFields value={draft} defaults={defaults} disabled={save.isPending}
          onChange={(key, mode) => setPatch({ ...patch, [key]: mode })} />
        {dirty && active && <Text size="xs" c="orange">{t('tuning.warning')}</Text>}
        <ErrorNotice error={error ?? save.error} />
        <Group justify="space-between" gap="xs">
          <Button variant="subtle" size="compact-sm" disabled={!custom || save.isPending}
            onClick={() => setPatch(inheritAll)}>{t('tuning.restore')}</Button>
          <Button size="xs" disabled={!dirty} loading={save.isPending} onClick={() => save.mutate(patch)}>{t('common.save')}</Button>
        </Group>
      </Stack></Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}
