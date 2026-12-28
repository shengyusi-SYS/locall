import { useTranslation } from 'react-i18next';
import type { ParseKeys } from 'i18next';
import { useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import {
  Alert, Badge, Button, CopyButton, Group, Modal, Skeleton, Stack,
  Text, Title, Tooltip, UnstyledButton,
} from '@mantine/core';
import { useMediaQuery } from '@mantine/hooks';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { IconAlertCircle, IconAppWindow, IconCheck, IconCopy, IconPlugConnected, IconWorld } from '@tabler/icons-react';
import { businessErrorText, errorText } from '../api/client';
import { managementQueries } from '../session';
import type { BusinessError, PeerConnection } from '../api/types';
import { controlStatus } from '../deviceNames';

export function PageHeader({ title, subtitle, action }: { title: string; subtitle?: string; action?: ReactNode }) {
  return <Group className="page-heading" justify="space-between" align="center" wrap="nowrap">
    <div><Title order={1}>{title}</Title>{subtitle && <Text c="dimmed" size="sm" mt={6}>{subtitle}</Text>}</div>
    {action}
  </Group>;
}

export function SectionHeader({ title, count, action }: { title: string; count?: number; action?: ReactNode }) {
  return <Group className="section-header" justify="space-between" wrap="nowrap">
    <Group gap={8} wrap="nowrap"><Title order={2}>{title}</Title>{count !== undefined && count > 0 && <Text className="section-count" size="xs">{count}</Text>}</Group>
    {action}
  </Group>;
}

export function ServiceIcon({ web = false, program = false, src }: { web?: boolean; program?: boolean; src?: string }) {
  const [failedSrc, setFailedSrc] = useState<string>();
  const Icon = program ? IconAppWindow : web ? IconWorld : IconPlugConnected;
  return <span className="service-icon" aria-hidden="true">
    {src && failedSrc !== src
      ? <img src={src} alt="" onError={() => setFailedSrc(src)} />
      : <Icon size={20} stroke={1.6} />}
  </span>;
}

export function ErrorNotice(props: { error: unknown } | { detail: BusinessError }) {
  if ('error' in props && !props.error) return null;
  return <Alert color="red" icon={<IconAlertCircle size={18} />} role="alert">
    <Text size="sm">{'detail' in props ? businessErrorText(props.detail) : errorText(props.error)}</Text>
  </Alert>;
}

export function ObjectError({ error }: { error?: BusinessError | null }) {
  return error ? <Text size="xs" c="red" mt={4}>{businessErrorText(error)}</Text> : null;
}

export function LoadingRows() {
  const { t } = useTranslation();
  return <Stack gap="sm" aria-label={t('common.loading')}><Skeleton h={54} /><Skeleton h={54} /><Skeleton h={54} /></Stack>;
}

export function EmptyState({ title, action }: { title: string; action: ReactNode }) {
  return <Stack gap="md" align="start" className="empty-state">
    <Text fw={500}>{title}</Text>
    {action}
  </Stack>;
}

const labels: Record<string, [ParseKeys, string]> = {
  running: ['status.enabled', 'teal'], stopped: ['status.stopped', 'gray'], starting: ['status.starting', 'blue'],
  waiting: ['status.waiting', 'orange'], stopping: ['status.stopping', 'yellow'], failed: ['status.error', 'red'],
};
export function StatusBadge({ state }: { state: string }) {
  const { t } = useTranslation();
  const [label, color] = labels[state] ?? ['status.unknown', 'gray'];
  return <Badge className="status-badge" variant="light" color={color} size="sm" fw={500} leftSection={<span className="status-dot" />}>{t(label)}</Badge>;
}

export function ConnectionBadge({ connection }: { connection?: PeerConnection }) {
  const { t } = useTranslation();
  const { label, color } = controlStatus(connection);
  return <Badge className="status-badge" variant="light" color={color} size="sm" fw={500} leftSection={<span className="status-dot" />}>{t(label)}</Badge>;
}

export function shortId(id: string) { return id.length > 20 ? `${id.slice(0, 10)}…${id.slice(-6)}` : id; }
export function Identity({ id }: { id: string }) {
  return <Tooltip label={id} multiline maw={360}><Text span size="sm" c="dimmed" className="mono identity">{shortId(id)}</Text></Tooltip>;
}
export function CopyValue({ value, label }: { value: string; label?: string }) {
  const { t } = useTranslation();
  return <CopyButton value={value}>{({ copied, copy }) => <Tooltip label={copied ? t('common.copied') : t('common.copy')}>
    <UnstyledButton onClick={copy} className="copy-value" aria-label={t('common.copyItem', { item: label ?? value })}>
      <Text component="span" className="mono" size="sm">{label ?? value}</Text>
      {copied ? <IconCheck size={15} color="var(--accent)" /> : <IconCopy size={15} />}
    </UnstyledButton>
  </Tooltip>}</CopyButton>;
}

function useDialogBack(opened: boolean, close: () => void, blocked = false) {
  useEffect(() => {
    if (!opened) return;
    return window.locallHost?.onBackButton?.(() => {
      if (!blocked) close();
      return true;
    });
  }, [opened, close, blocked]);
}

export function FormModal({ title, opened, onClose, children, submitting = false, expanded = false }: {
  title: string; opened: boolean; onClose: () => void; children: ReactNode; submitting?: boolean; expanded?: boolean;
}) {
  const { t } = useTranslation();
  const mobile = useMediaQuery('(max-width: 47.99em)');
  const close = () => { if (!submitting) onClose(); };
  useDialogBack(opened, onClose, submitting);
  return <Modal className={expanded ? 'form-modal form-expanded' : 'form-modal'} title={title} opened={opened} onClose={close} centered={!mobile} size={expanded ? 'lg' : 'md'}
    closeOnClickOutside={!submitting} closeOnEscape={!submitting} closeButtonProps={{ disabled: submitting, 'aria-label': t('common.closeForm') }}>{children}</Modal>;
}

export function useCommand<T, R>(fn: (value: T) => Promise<R>, done?: () => void) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: fn,
    onSuccess: done,
    onSettled: () => {
      void client.invalidateQueries(managementQueries);
    },
  });
}

interface Confirmation { title: string; description?: string; label?: string; action: () => Promise<unknown> }
export function useConfirmation() {
  const { t } = useTranslation();
  const [current, setCurrent] = useState<Confirmation | null>(null);
  const mutation = useCommand((action: () => Promise<unknown>) => action(), () => setCurrent(null));
  const close = () => { if (!mutation.isPending) { setCurrent(null); mutation.reset(); } };
  return {
    opened: Boolean(current),
    confirm: (value: Confirmation) => { mutation.reset(); setCurrent(value); },
    dialog: <FormModal opened={Boolean(current)} onClose={close} title={current?.title ?? ''} submitting={mutation.isPending}>
      <Stack>{current?.description && <Text size="sm">{current.description}</Text>}<ErrorNotice error={mutation.error} />
        <Group className="form-actions" justify="flex-end"><Button variant="subtle" color="gray" onClick={close} disabled={mutation.isPending}>{t('common.cancel')}</Button>
          <Button color="red" loading={mutation.isPending} onClick={() => current && mutation.mutate(current.action)}>{current?.label ?? t('common.confirm')}</Button>
        </Group>
      </Stack>
    </FormModal>,
  };
}

export function FormActions({ loading, label, onCancel, danger = false, disabled = false }: {
  loading: boolean; label?: string; onCancel?: () => void; danger?: boolean; disabled?: boolean;
}) {
  const { t } = useTranslation();
  return <Group className="form-actions" justify="flex-end">
    {onCancel && <Button variant="subtle" color="gray" disabled={loading} onClick={onCancel}>{t('common.cancel')}</Button>}
    <Button type="submit" loading={loading} disabled={disabled} color={danger ? 'red' : undefined}>{label ?? t('common.save')}</Button>
  </Group>;
}
