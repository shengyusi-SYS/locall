import { Accordion, Autocomplete, Button, Group, NumberInput, Select, Stack, Switch, Text, TextInput } from '@mantine/core';
import type { UseFormReturnType } from '@mantine/form';
import { useTranslation } from 'react-i18next';
import type { Egress, LinkReport, NetworkInterfaces, NodeView, Settings } from '../api/types';
import { canMapPort, defaultDirectPort, type networkValues } from '../networkDraft';
import { interfaceLabel } from '../servicePresentation';
import { CopyValue, ObjectError } from './shared';

type NetworkForm = UseFormReturnType<ReturnType<typeof networkValues>>;

const selection = (policy: Egress) => policy.mode === 'interface' ? policy.interface_id : policy.mode;

export function NetworkEgress({ network, value, settings, node, disabled, onChange }: {
  network: NetworkInterfaces; value: Egress; settings: Settings; node?: NodeView;
  disabled: boolean; onChange: (value: Egress) => void;
}) {
  const { t } = useTranslation();
  const { active_egress: active, egress: saved } = settings;
  const supports = (mode: Egress['mode']) => network.supported_modes.includes(mode);
  const choices = [{ value: 'system', label: t('network.system') }];
  if (supports('prefer_physical')) choices.push({ value: 'prefer_physical', label: t('network.physical') });
  const interfaces = supports('interface') ? network.interfaces.map((item) => ({
    value: item.id, label: interfaceLabel(item, true),
  })) : [];
  const label = (policy: Egress) => [...choices, ...interfaces].find((choice) => choice.value === selection(policy))?.label;
  const cellular = network.supports_cellular_policy && value.mode === 'prefer_physical';
  const policies = (['fallback', 'auto', 'never'] as const).map((item) => ({
    value: item, label: t(`network.cellular_${item}`),
  }));
  const changed = active && (selection(value) !== selection(active) ||
    (cellular && active.mode === 'prefer_physical' && value.cellular !== active.cellular));
  const activeLabel = active?.mode === 'prefer_physical' && active.cellular
    ? `${t('network.mobileData')} · ${t(`network.cellular_${active.cellular}`)}`
    : active && label(active);
  const unavailable = !label(value);
  const selected = network.interfaces.find((item) => item.id === selection(value));
  const physical = value.mode === 'prefer_physical' || (selected && ['ethernet', 'wifi', 'cellular'].includes(selected.kind));
  const scope = network.scope.map((key) => key === 'lan' ? t('network.discoveryLan')
    : key === 'infrastructure' ? t('network.infrastructure') : key.toUpperCase());
  return <Stack gap="xs">
    <Select label={t('network.egress')} allowDeselect={false} disabled={disabled || (!unavailable && network.supported_modes.length === 1)}
      value={selection(value)} data={[
        ...choices,
        ...(interfaces.length ? [{ group: t('network.interface'), items: interfaces }] : []),
        ...(unavailable ? [{ value: selection(value), label: t('network.unavailable'), disabled: true }] : []),
      ]}
      onChange={(key) => {
        if (!key || key === selection(value)) return;
        if (key === 'prefer_physical') {
          onChange(saved?.mode === key ? saved : { mode: key, cellular: network.supports_cellular_policy ? 'fallback' : undefined });
        } else {
          onChange(key === 'system' ? { mode: key } : { mode: 'interface', interface_id: key });
        }
      }}
      renderOption={({ option }) => {
        const item = network.interfaces.find((item) => item.id === option.value);
        return <Stack gap={2} className="row-content">
          <Text size="sm">{option.label}</Text>
          {item && <Text size="xs" className="mono" c="dimmed">{item.addresses.join(' · ')}</Text>}
        </Stack>;
      }} />
    {cellular && <Select label={t('network.mobileData')} disabled={disabled} allowDeselect={false}
      value={value.cellular ?? 'fallback'} data={policies}
      onChange={(key) => {
        const option = policies.find((item) => item.value === key);
        if (option) onChange({ mode: 'prefer_physical', cellular: option.value });
      }} />}
    <Stack gap={2}>
      {unavailable && <Text size="xs" c="orange">{t('network.egressUnavailable')}</Text>}
      {changed && <Text size="xs" c="dimmed">{t('network.active', { value: activeLabel ?? t('network.unavailable') })}</Text>}
      {node?.runtime === 'waiting'
        ? <Text size="sm" role="status" c="orange">{saved?.mode === 'prefer_physical' && saved.cellular === 'never'
          ? t('network.waitingWifi') : t('network.waiting')}</Text>
        : node?.mobile_network && <Text size="sm" role="status">{t('network.selected', { name: interfaceLabel({ kind: node.mobile_network }) })}</Text>}
      {physical && <Text size="xs" c="dimmed">{t('network.physicalHint')}</Text>}
      {!cellular && value.mode !== 'system' && scope.length > 0 && <Text size="xs" c="dimmed">{t('network.scope', { list: scope.join(t('common.separator')) })}</Text>}
    </Stack>
  </Stack>;
}

export function DirectPort({ form, disabled, report }: {
  form: NetworkForm; disabled: boolean; report?: LinkReport;
}) {
  const { t } = useTranslation();
  const enabled = form.values.directPort !== 0;
  const active = form.isDirty('directPort') ? undefined : report;
  return <Stack gap="xs">
    <Switch className="setting-switch" labelPosition="left" label={t('network.directPort')}
      description={t('network.directHint')} checked={enabled} disabled={disabled}
      onChange={(event) => form.setFieldValue('directPort',
        event.currentTarget.checked ? form.getInitialValues().directPort || defaultDirectPort : 0)} />
    {enabled && <>
      <NumberInput aria-label={t('network.directPort')} rightSection="TCP / UDP" rightSectionWidth={102}
        min={1} max={65535} clampBehavior="strict" allowDecimal={false} allowNegative={false} disabled={disabled}
        {...form.getInputProps('directPort')} />
      <ObjectError error={active?.tcp_listen_error} />
      {!!active?.tcp_listen_addresses.length && <Accordion variant="filled">
        <Accordion.Item value="addresses">
          <Accordion.Control>{t('network.localAddresses')}</Accordion.Control>
          <Accordion.Panel><Stack gap={0} align="flex-start">
            {active.tcp_listen_addresses.map((address) => <CopyValue key={address} value={address} />)}
          </Stack></Accordion.Panel>
        </Accordion.Item>
      </Accordion>}
    </>}
  </Stack>;
}

export function TcpPunch({ form, disabled, network }: {
  form: NetworkForm; disabled: boolean; network?: NetworkInterfaces;
}) {
  const { t } = useTranslation();
  const { egress, ip, candidate, mapping } = form.values;
  const addresses = network?.interfaces.filter((nic) => {
    if (egress.mode === 'interface') return egress.interface_id === nic.id;
    if (egress.mode === 'prefer_physical' && egress.cellular === 'never') return nic.kind === 'wifi' || nic.kind === 'ethernet';
    return true;
  })
    .flatMap((nic) => nic.addresses.filter((ip) => !/^fe[89ab][\da-f]:/i.test(ip)).map((ip) => ({ ip, name: nic.name }))) ?? [];
  const suggestions = new Map(addresses.map(({ ip, name }) => [ip, name]));
  return <Stack gap="sm">
    <div className="tcp-fields">
      <Autocomplete label={t('network.local')} placeholder={t('network.automatic')} clearable autoCapitalize="off" spellCheck={false}
        data={[...suggestions.keys()]} disabled={disabled} {...form.getInputProps('ip')}
        renderOption={({ option }) => <Stack gap={0} className="row-content"><Text size="sm" className="mono">{option.value}</Text>
          <Text c="dimmed" size="xs">{suggestions.get(option.value)}</Text></Stack>} />
      <NumberInput label={t('common.portLabel')} placeholder={t('common.auto')} min={1} max={65535} allowDecimal={false}
        disabled={!ip.trim() || disabled} {...form.getInputProps('port')} />
    </div>
    {ip.trim() && <TextInput label={t('network.external')} placeholder="203.0.113.20:42000"
      autoComplete="off" autoCapitalize="off" spellCheck={false} disabled={disabled} {...form.getInputProps('candidate')} />}
    {canMapPort(egress) && (!ip.trim() || !candidate.trim()) && <Switch className="setting-switch" labelPosition="left" label={t('network.mapping')} disabled={disabled}
      {...form.getInputProps('mapping', { type: 'checkbox' })} />}
    {(ip || (canMapPort(egress) && !mapping)) && <Group justify="flex-end">
      <Button variant="subtle" size="compact-xs" disabled={disabled}
        onClick={() => form.setValues({ ip: '', port: '', candidate: '', mapping: true })}>{t('network.reset')}</Button>
    </Group>}
  </Stack>;
}
