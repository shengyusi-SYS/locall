import { useTranslation } from 'react-i18next';
import { NumberInput, Stack, Text } from '@mantine/core';
import { useLocalizedForm } from '../useLocalizedForm';
import type { components } from '../api/schema';
import { ErrorNotice, FormActions, FormModal } from './shared';

type Conflict = components['schemas']['PortConflict'];
type EntryPort = components['schemas']['EntryPort'];

export default function PortConflictsDialog({ conflicts, endpoints, submitting, error, onSave, onClose }: {
  conflicts: Conflict[];
  endpoints?: components['schemas']['RemoteEndpoint'][];
  submitting: boolean;
  error: unknown;
  onSave: (ports: EntryPort[]) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const form = useLocalizedForm({
    initialValues: { ports: conflicts.map((conflict) => conflict.suggested_port as number | string) },
    validate: { ports: (values) => values.every((port) => typeof port === 'number' && port > 0 && port <= 65535)
      && new Set(values.map((port, i) => `${conflicts[i].protocol ?? 'tcp'}:${port}`)).size === values.length
      ? null : t('conflict.distinct') },
  });
  const submit = form.onSubmit(({ ports }) => onSave(conflicts.map(({ endpoint_id }, index) => ({
    endpoint_id, port: Number(ports[index]),
  }))));
  return <FormModal title={t('conflict.taken')} opened onClose={onClose} submitting={submitting}>
    <form onSubmit={submit}><Stack>
      {conflicts.map((conflict, index) => {
        const remote = endpoints?.find(({ id }) => id === conflict.endpoint_id);
        const protocol = (conflict.protocol ?? 'tcp').toUpperCase();
        return <NumberInput key={conflict.endpoint_id} min={1} max={65535} allowDecimal={false} allowNegative={false}
          label={[conflict.name, t('port.local', { protocol })].filter(Boolean).join(' · ')}
          description={remote ? t('conflict.remote', { port: remote.port }) : t('conflict.unchanged')}
          {...form.getInputProps(`ports.${index}`)} />;
      })}
      {form.errors.ports && <Text size="sm" c="red" role="alert">{form.errors.ports}</Text>}
      <ErrorNotice error={error} />
      <FormActions loading={submitting} label={conflicts.length > 1 ? t('conflict.useMany') : t('conflict.use')} onCancel={onClose} />
    </Stack></form>
  </FormModal>;
}
