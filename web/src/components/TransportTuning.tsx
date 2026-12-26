import { useTranslation } from 'react-i18next';
import { Accordion, Button, Group, NumberInput, Select, SegmentedControl, SimpleGrid, Stack, Switch, Text } from '@mantine/core';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { api, read } from '../api/client';
import { nodeQuery } from '../api/queries';
import { ErrorNotice } from './shared';
import type { components } from '../api/schema';
import { automaticTransport } from '../networkDraft';
import { congestionLabels } from '../servicePresentation';

type Transport = components['schemas']['TransportSettings'];
const windows = [
  ['stream_window_mib', 'tuning.stream'],
  ['receive_window_mib', 'tuning.receive'],
  ['send_window_mib', 'tuning.send'],
] as const;
const targets = [['upload_mbps', 'tuning.upload'], ['download_mbps', 'tuning.download']] as const;
const algorithms = () => (Object.keys(congestionLabels) as Transport['congestion'][]).map((value) => ({ value, label: congestionLabels[value] }));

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
        {t('tuning.title')}<Text component="span" size="xs" c="dimmed">{congestionLabels[value.congestion]}</Text>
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
        <Stack gap={6}>
          <Text size="sm" fw={500}>{t('tuning.windows')}</Text>
          <SimpleGrid cols={3} spacing="xs">{windows.map(input)}</SimpleGrid>
        </Stack>
        <Group justify="space-between" gap="xs">
          {active && <Text size="xs" c="dimmed">{t('tuning.active', { algorithm: congestionLabels[active.congestion], windows: windows.map(([key]) => active[key]).join('/') })}</Text>}
          <Button size="compact-xs" variant="subtle" disabled={disabled} onClick={() => onChange(automaticTransport)}>{t('common.reset')}</Button>
        </Group>
      </Stack></Accordion.Panel>
    </Accordion.Item>
  </Accordion>;
}

type Overrides = components['schemas']['ServiceTuning'];
const inheritAll = { congestion: null, upload_mbps: null, download_mbps: null, loss_compensation: null };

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
      await client.cancelQueries({ queryKey });
      client.setQueryData(queryKey, value);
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
  const current = congestionLabels[effective.congestion];
  const summary = Object.keys(overrides).length ? current : t('tuning.global', { value: current });
  return <Accordion variant="filled" value={open ? 'transport' : null} onChange={(v) => setOpen(!!v)}>
    <Accordion.Item value="transport">
      <Accordion.Control><Group justify="space-between" gap="xs" pr="xs">
        <Text component="span" fw={600} size="sm">{t('tuning.title')}</Text>
        <Text component="span" size="xs" c="dimmed">{dirty ? t('tuning.unsaved') : summary}</Text>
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
