import { useEffect, useRef, type ReactNode } from 'react';
import { ActionIcon, Group, Stack, Switch, Title } from '@mantine/core';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { IconArrowLeft, IconX } from '@tabler/icons-react';
import { useTranslation } from 'react-i18next';
import { api, read } from '../api/client';
import { entriesQuery, nodeQuery, servicesQuery } from '../api/queries';
import type { Entry, ProvidedService } from '../api/types';
import { ErrorNotice } from './shared';

export function ServiceSwitch(props: { entry: Entry } | { service: ProvidedService }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const local = 'entry' in props;
  const enabled = local ? props.entry.service_enabled : props.service.enabled;
  const change = useMutation({
    mutationFn: async (enabled: boolean) => {
      if (local) {
        await read(api.PATCH('/api/v1/entries/{entry_id}', {
          params: { path: { entry_id: props.entry.id } }, body: { service_enabled: enabled },
        }));
      } else {
        await read(api.PATCH('/api/v1/services/{service_id}', {
          params: { path: { service_id: props.service.id } }, body: { enabled },
        }));
      }
    },
    onSuccess: () => Promise.all([local ? entriesQuery : servicesQuery, nodeQuery]
      .map(({ queryKey }) => client.invalidateQueries({ queryKey }))),
  });
  return <>
    <Switch className="setting-switch" labelPosition="left" label={t(local ? 'entry.useHere' : 'service.provide')}
      description={local && props.entry.provider_enabled === false ? t('entry.providerDisabled') : undefined}
      checked={change.isPending ? change.variables : enabled !== false} disabled={change.isPending}
      onChange={(event) => change.mutate(event.currentTarget.checked)} />
    <ErrorNotice error={change.error} />
  </>;
}

export function ServicePanel({ title, scope, onClose, children }: {
  title: string; scope: ReactNode; onClose: () => void; children: ReactNode;
}) {
  const { t } = useTranslation();
  const close = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const trigger = document.querySelector<HTMLElement>('.service-row[data-selected] .service-summary');
    close.current?.focus({ preventScroll: true });
    return () => trigger?.focus({ preventScroll: true });
  }, []);
  useEffect(() => {
    const back = () => {
      if (document.querySelector('[role="dialog"], [aria-haspopup][aria-expanded="true"], [role="combobox"][aria-expanded="true"]')) return false;
      onClose();
      return true;
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing || event.repeat) return;
      if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement) return;
      back();
    };
    // Inspect the open layer before its Escape handler dismisses it.
    window.addEventListener('keydown', escape, true);
    const unregister = window.locallHost?.onBackButton?.(back);
    return () => {
      window.removeEventListener('keydown', escape, true);
      unregister?.();
    };
  }, [onClose]);
  return <aside className="service-panel" aria-label={t('service.details', { name: title })}>
    <Group className="panel-bar" wrap="nowrap" gap="xs">
      <ActionIcon ref={close} onClick={onClose} aria-label={t('common.closeDetails')} variant="subtle" color="gray">
        <IconX className="panel-dismiss" size={19} />
        <IconArrowLeft className="panel-back" size={20} />
      </ActionIcon>
      <div className="row-content">{scope}</div>
    </Group>
    <Stack gap="lg" className="panel-body">
      <Title order={2}>{title}</Title>
      {children}
    </Stack>
  </aside>;
}
