import { useTranslation } from 'react-i18next';
import { useEffect } from 'react';
import { NumberInput, Stack, Text } from '@mantine/core';
import { useLocalizedForm } from '../useLocalizedForm';
import { useMutation, useQuery } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import { availablePort } from '../api/queries';
import type { Entry } from '../api/types';
import { ErrorNotice, FormActions, FormModal } from './shared';

function isPortConflict(error: unknown) {
  return error instanceof ApiError && error.detail.code === 'PORT_IN_USE';
}

export default function EntryPortDialog({ protocol, port, conflict = false, onSave, onClose }: {
  protocol: Entry['protocol']; port?: number; conflict?: boolean; onSave: (port: number) => Promise<unknown>; onClose: () => void;
}) {
  const { t } = useTranslation();
  const form = useLocalizedForm({ initialValues: { port: (conflict ? '' : port ?? '') as string | number }, validate: {
    port: (value) => value !== '' && Number.isInteger(Number(value)) && Number(value) >= 1 && Number(value) <= 65535 ? null : t('port.range'),
  } });
  const suggested = useQuery({
    queryKey: ['available-entry-port', protocol],
    queryFn: () => availablePort(protocol),
    enabled: conflict, gcTime: 0, retry: false, refetchOnWindowFocus: false,
  });
  useEffect(() => {
    if (suggested.data) form.setFieldValue('port', suggested.data.port);
  }, [suggested.data]);
  const mutation = useMutation({ mutationFn: onSave, retry: false, onSuccess: onClose,
    onError: (error) => { if (isPortConflict(error)) void suggested.refetch(); },
  });
  return <FormModal title={conflict ? t('port.unavailable') : t('port.edit')} opened onClose={onClose} submitting={mutation.isPending}>
    <form onSubmit={form.onSubmit(({ port: value }) => { if (!mutation.isPending) mutation.mutate(Number(value)); })}><Stack>
      {conflict && <Text size="sm">{port ? t('port.inUse', { port }) : t('port.localUnavailable')}</Text>}
      <NumberInput label={t('port.local', { protocol: protocol.toUpperCase() })} min={1} max={65535} allowDecimal={false} allowNegative={false} disabled={mutation.isPending || suggested.isFetching} {...form.getInputProps('port')} />
      <ErrorNotice error={mutation.error ?? (conflict ? suggested.error : null)} />
      <FormActions loading={mutation.isPending} disabled={form.values.port === '' || suggested.isFetching} onCancel={onClose} label={conflict ? t('conflict.use') : t('common.save')} />
    </Stack></form>
  </FormModal>;
}
