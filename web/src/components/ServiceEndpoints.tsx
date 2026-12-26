import { useTranslation } from 'react-i18next';
import { ActionIcon, Button, Group, Menu, Stack, Text, TextInput } from '@mantine/core';
import type { UseFormReturnType } from '@mantine/form';
import { IconCheck, IconChevronDown, IconPlus, IconTrash } from '@tabler/icons-react';
import { endpointField, type ServiceDraft, type ServiceTarget } from '../serviceDraft';
import type { Protocol } from '../api/types';
import classes from './ServiceForm.module.css';

function ProtocolMenu({ label, value, onChange }: {
  label: string; value?: Protocol; onChange: (protocol: Protocol) => void;
}) {
  const { t } = useTranslation();
  const title = value?.toUpperCase() ?? t('form.chooseProtocol');
  return <Menu position="bottom-end">
    <Menu.Target>
      <Button size="compact-sm" variant={value ? 'subtle' : 'light'} color={value ? 'gray' : undefined}
        aria-label={`${label} · ${title}`} rightSection={<IconChevronDown size={14} />}>{title}</Button>
    </Menu.Target>
    <Menu.Dropdown>
      {(['tcp', 'udp'] as const).map((protocol) => <Menu.Item key={protocol} onClick={() => onChange(protocol)}
        rightSection={value === protocol && <IconCheck size={15} />}>{protocol.toUpperCase()}</Menu.Item>)}
    </Menu.Dropdown>
  </Menu>;
}

export function ServiceEndpoints({ form, target, editing, detecting }: {
  form: UseFormReturnType<ServiceDraft>; target: ServiceTarget; editing: boolean; detecting: boolean;
}) {
  const { t } = useTranslation();
  const fixed = form.values.kind === 'port';
  const multiple = target.endpoints.length > 1;
  const addPort = () => {
    const index = form.values.endpoints.length;
    form.insertListItem('endpoints', endpointField());
    requestAnimationFrame(() => form.getInputNode(`endpoints.${index}.address`)?.focus());
  };
  return <Stack gap={8}>
    <Group justify="space-between" gap={4}>
      <Text component="label" htmlFor={form.values.endpoints[0].key} size="sm" fw={500}>
        {editing ? t(fixed ? 'form.fixed' : 'form.custom') : t('form.target')}
      </Text>
      {!fixed && <Button variant="subtle" size="compact-sm" disabled={target.endpoints.length >= 32}
        onClick={addPort} leftSection={<IconPlus size={16} />}>{t('form.addPort')}</Button>}
    </Group>
    {target.endpoints.map((endpoint, index) => {
      const field = form.values.endpoints[index];
      const path = `endpoints.${index}`;
      const address = form.getInputProps(`${path}.address`);
      const showProtocol = !detecting && !!endpoint.target && !field.address.includes('://');
      const recognized = endpoint.web_url ? endpoint.web_url.split(':')[0].toUpperCase() : !showProtocol && endpoint.protocol?.toUpperCase();
      const result = !detecting && endpoint.target && endpoint.target !== field.address.trim()
        ? [recognized, endpoint.target].filter(Boolean).join(' · ') : '';
      return <div key={field.key} className={classes.endpoint} data-multiple={multiple || undefined}>
        <TextInput id={field.key} className={classes.address} aria-label={multiple ? t('form.nthTarget', { index: index + 1 }) : t('form.target')}
          placeholder={t('target.example')} autoComplete="off" autoCapitalize="off" spellCheck={false}
          data-autofocus={index === 0 || undefined} {...address} onChange={(event) => {
            address.onChange(event);
            if (!field.id && field.protocol) form.setFieldValue(`${path}.protocol`, undefined);
          }}
          rightSectionWidth={endpoint.protocol ? 80 : 116}
          rightSection={showProtocol && <ProtocolMenu value={endpoint.protocol}
            label={multiple ? t('form.nthProtocol', { index: index + 1 }) : t('form.protocol')}
            onChange={(protocol) => form.setFieldValue(`${path}.protocol`, protocol)} />}
          description={!endpoint.protocol ? t('form.bothProtocols') : result && <span className="mono">{result}</span>}
          inputWrapperOrder={['input', 'description', 'error']} />
        {!fixed && (multiple || field.name || form.getInitialValues().endpoints.some((item) => item.key === field.key && item.name)) &&
          <TextInput className={classes.portName} aria-label={t('form.nthName', { index: index + 1 })} placeholder={t('form.portName')} {...form.getInputProps(`${path}.name`)} />}
        {multiple && <ActionIcon variant="subtle" color="gray" aria-label={t('form.removePort', { index: index + 1 })}
          onClick={() => form.removeListItem('endpoints', index)}><IconTrash size={17} /></ActionIcon>}
      </div>;
    })}
    {!editing && (fixed || (!multiple && !form.values.endpoints[0].address)) &&
      <Text size="xs" c="dimmed">{t(fixed ? 'form.fixedNotice' : 'form.keepAccess')}</Text>}
  </Stack>;
}
