import { useTranslation } from 'react-i18next';
import { Button, Code, Group, Stack, Text } from '@mantine/core';
import { useMutation, useQuery } from '@tanstack/react-query';
import { ApiError, api, read } from '../api/client';
import type { components } from '../api/schema';
import { CopyValue, ErrorNotice, FormModal, LoadingRows } from './shared';

const endpoint = '/api/v1/remote-services/{peer_id}/{service_id}/script';

export function ClientScriptApproval({ peerId, serviceId, device, name, onClose, onApproved }: {
  peerId: string; serviceId: string; device: string; name: string; onClose: () => void; onApproved: () => void;
}) {
  const { t } = useTranslation();
  const params = { path: { peer_id: peerId, service_id: serviceId } };
  const script = useQuery({
    queryKey: ['client-script', peerId, serviceId],
    queryFn: () => read(api.GET(endpoint, { params })),
    staleTime: 'static', gcTime: 0, retry: false,
  });
  const approve = useMutation({
    mutationFn: (body: components['schemas']['ClientScript']) => read(api.POST(endpoint, { params, body })),
    onSuccess: onApproved,
  });
  const changed = approve.error instanceof ApiError && approve.error.detail.code === 'SERVICE_RULE_CHANGED';
  return <FormModal opened expanded title={t('approval.title')} onClose={onClose} submitting={approve.isPending}>
    <Stack>
      <div>
        <Text fw={600} style={{ overflowWrap: 'anywhere' }}>{device} · {name}</Text>
        {script.data && <CopyValue value={script.data.digest} label={t('approval.digest', { digest: script.data.digest.slice(0, 12) })} />}
      </div>
      {script.isPending && <LoadingRows />}
      {script.data && <>
        <Text size="sm">{t('approval.description')}</Text>
        <Code block mah="36dvh" aria-label={t('approval.source')} style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', overflow: 'auto' }}>
          {script.data.source}
        </Code>
      </>}
      <ErrorNotice error={script.error ?? approve.error} />
      <Group className="form-actions" justify="flex-end">
        <Button variant="subtle" color="gray" onClick={onClose} disabled={approve.isPending}>{t('common.cancel')}</Button>
        {script.isError || changed ? <Button onClick={() => { approve.reset(); void script.refetch(); }}>{t('approval.fetch')}</Button>
          : <Button disabled={!script.data || script.isFetching} loading={approve.isPending}
            onClick={() => script.data && approve.mutate(script.data)}>{t('approval.allow')}</Button>}
      </Group>
    </Stack>
  </FormModal>;
}
