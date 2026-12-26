import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { ActionIcon, Button, CopyButton, Menu } from '@mantine/core';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';
import { IconCopy, IconDots, IconPencil, IconPlayerPause, IconTrash } from '@tabler/icons-react';
import { ApiError, api, read } from '../api/client';
import { entriesQuery, nodeQuery } from '../api/queries';
import type { Entry } from '../api/types';
import { receivedKey, type ReceivedService } from '../serviceCatalog';
import { entryAddress, entryClient, entryPresentation } from '../servicePresentation';
import { EntryAccessButton } from './OpenServiceButton';
import { useJoinService } from './useJoinService';
import { EntryPortDialog } from './ServiceControls';
import { useCommand, useConfirmation } from './shared';

function joinRequest(item: ReceivedService, endpoint?: string) {
  return { peer_id: item.peerId, service_id: item.serviceId, endpoint_id: endpoint,
    device: item.device, name: item.summary.name, endpoints: item.remote?.endpoints };
}

function CopyItem({ value, label }: { value: string; label: string }) {
  const { t } = useTranslation();
  return <CopyButton value={value}>{({ copied, copy }) =>
    <Menu.Item leftSection={<IconCopy size={16} />} closeMenuOnClick={false} onClick={copy}>{copied ? t('common.copied') : label}</Menu.Item>
  }</CopyButton>;
}

export function useEntryActions(items: ReceivedService[], onJoined: (key: string) => void) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const { data: node } = useQuery(nodeQuery);
  const [editing, setEditing] = useState<Entry>();
  const removal = useConfirmation();
  const { join, setReview, dialogs: joinDialogs, error: joinError } =
    useJoinService(({ peer_id, service_id }) => onJoined(receivedKey(peer_id, service_id)));
  const joinAction = (item: ReceivedService, endpoint?: string) => {
    const request = joinRequest(item, endpoint);
    const busy = join.isPending && join.variables.peer_id === item.peerId && join.variables.service_id === item.serviceId
      && join.variables.endpoint_id === endpoint;
    return <Button variant="light" loading={busy}
      disabled={join.isPending || !node || ['starting', 'stopping'].includes(node.runtime)}
      onClick={() => item.needsApproval && node?.runtime === 'running' ? setReview(request) : join.mutate(request)}>
      {node?.runtime !== 'running' ? t('entry.start') : item.needsApproval ? t('adapter.review') : t('entry.connect')}
    </Button>;
  };
  const change = useCommand(async ({ id, enabled }: { id: string; enabled: boolean }) => {
    const entry = await read(api.PATCH('/api/v1/entries/{entry_id}', { params: { path: { entry_id: id } }, body: { enabled } }));
    if (entry.adapter_id) return;
    client.setQueryData(entriesQuery.queryKey, (items) => items?.map((item) => item.id === id ? entry : item));
    if (enabled && entry.access === 'port_in_use') setEditing(entry);
  });
  const connect = useCommand((entry: Entry) => read(api.POST('/api/v1/entries/{entry_id}/connect', { params: { path: { entry_id: entry.id } } })));

  const remove = (entry: Entry, name: string) => removal.confirm({
    title: t('entry.removeTitle', { name }), description: entry.adapter_id ? t('entry.removeChannels') : t('entry.stopAddress', { address: entry.listen_addr }), label: t('entry.remove'),
    action: () => read(api.DELETE('/api/v1/entries/{entry_id}', { params: { path: { entry_id: entry.id } } })),
  });

  const actions = (entry: Entry, name: string, menu = false) => {
    const split = entry.listen_addr.lastIndexOf(':');
    const host = entry.listen_addr.slice(0, split);
    const port = entry.listen_addr.slice(split + 1);
    const state = entryPresentation(entry, node);
    const changing = (change.isPending && change.variables.id === entry.id)
      || (join.isPending && join.variables.peer_id === entry.peer_id && join.variables.service_id === entry.service_id);
    const needsApproval = state.action === 'review';
    const resume = () => {
      if (!entry.adapter_id) return change.mutate({ id: entry.id, enabled: true });
      const item = items.find((item) => item.peerId === entry.peer_id && item.serviceId === entry.service_id);
      if (!item) return;
      const request = joinRequest(item);
      if (needsApproval) setReview(request);
      else join.mutate(request);
    };
    return <>
      {entry.primary && state.usable && <EntryAccessButton entry={entry} primary={menu} />}
      {state.action === 'port' && !entry.adapter_id && <Button variant="light" color="orange" onClick={() => setEditing(entry)}>{t('entry.changePort')}</Button>}
      {state.action === 'remove' && <Button variant="default" onClick={() => remove(entry, name)}>{t('common.remove')}</Button>}
      {state.action === 'connect' && <Button variant="light" loading={connect.isPending && connect.variables.id === entry.id}
        onClick={() => connect.mutate(entry)}>{t('common.retry')}</Button>}
      {(state.action === 'resume' || state.action === 'retry' || needsApproval) && <Button variant="light" loading={changing} onClick={resume}>
        {state.action === 'resume' ? t('common.resume') : needsApproval ? t('adapter.review') : t('common.retry')}
      </Button>}
      {state.action === 'device' && <Button component={Link} variant="light" to={`/devices/${entry.peer_id}`} state={{ back: true }}>{t('device.view')}</Button>}
      {menu && <Menu position="bottom-end" withinPortal><Menu.Target>
        <ActionIcon variant="subtle" color="gray" aria-label={t('entry.actions', { name })} disabled={changing}><IconDots size={18} /></ActionIcon>
      </Menu.Target><Menu.Dropdown>
        {entry.primary && !state.usable && <CopyItem value={entryAddress(entry)} label={t('entry.copy')} />}
        {!entry.adapter_id && <>
          <CopyItem value={host} label={t('entry.copyHost')} />
          <CopyItem value={port} label={t('entry.copyPort')} />
          {entryClient(entry) === 'ssh' && <CopyItem value={`ssh -p ${port} ${host}`} label={t('entry.copyCommand')} />}
        </>}
        {entry.enabled && <Menu.Item leftSection={<IconPlayerPause size={16} />}
          onClick={() => change.mutate({ id: entry.id, enabled: false })}>{t('entry.pause')}</Menu.Item>}
        {!entry.adapter_id && state.action !== 'port' && <Menu.Item leftSection={<IconPencil size={16} />} onClick={() => setEditing(entry)}>{t('entry.editPort')}</Menu.Item>}
        {state.action !== 'remove' && <Menu.Item color="red" leftSection={<IconTrash size={16} />} onClick={() => remove(entry, name)}>{t('entry.remove')}</Menu.Item>}
      </Menu.Dropdown></Menu>}
    </>;
  };

  const errorFor = (item: ReceivedService) => {
    if (joinError && join.variables?.peer_id === item.peerId && join.variables.service_id === item.serviceId) return joinError;
    if (change.error && item.entries.some((entry) => change.variables.id === entry.id)) return change.error;
    if (connect.error && item.entries.some((entry) => connect.variables.id === entry.id)) return connect.error;
  };

  const dialogs = <>
    {joinDialogs}
    {editing && <EntryPortDialog protocol={editing.protocol} port={Number(editing.listen_addr.split(':').at(-1))} conflict={editing.access === 'port_in_use'}
      onClose={() => setEditing(undefined)} onSave={async (port) => {
        const entry = await read(api.PATCH('/api/v1/entries/{entry_id}', { params: { path: { entry_id: editing.id } }, body: { port } }));
        client.setQueryData(entriesQuery.queryKey, (items) => items?.map((item) => item.id === entry.id ? entry : item));
        if (entry.access === 'port_in_use' && entry.last_error) throw new ApiError(409, entry.last_error);
      }} />}

    {removal.dialog}
  </>;
  return { actions, joinAction, errorFor, dialogs };
}

export type EntryActions = ReturnType<typeof useEntryActions>;
