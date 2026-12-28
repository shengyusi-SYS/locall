import { useTranslation } from 'react-i18next';
import { lazy, Suspense, useRef, useState } from 'react';
import { ActionIcon, Alert, Button, Center, Group, Loader, Menu, Stack, Text, Tooltip, UnstyledButton } from '@mantine/core';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, Navigate, Route, Routes, useLocation, useNavigate } from 'react-router-dom';
import { IconActivity, IconArrowLeft, IconChevronDown, IconDeviceLaptop, IconLogout, IconPencil, IconPlayerPause, IconPlayerPlay, IconSettings, IconX } from '@tabler/icons-react';
import { api, read } from './api/client';
import { type LaunchContext, LocalManagement, useManagementSession, useSessionChange } from './session';
import { forwardingAction, nodeQuery, setForwarding } from './api/queries';
import { useInvitationInbox } from './invitationInput';
import { sampleInterval, workspaceMonitorUrl } from './linkMonitor';
import { LanguageMenu } from './components/LanguageMenu';
import { AuthPage } from './pages/Auth';
import { ErrorNotice, LoadingRows, useCommand } from './components/shared';
import { DeviceNameDialog } from './components/DeviceNaming';

const WorkspacePage = lazy(() => import('./pages/Workspace').then((module) => ({ default: module.WorkspacePage })));
const DeviceDetailPage = lazy(() => import('./pages/Devices').then((module) => ({ default: module.DeviceDetailPage })));
const PairingStartPage = lazy(() => import('./pages/Pairing').then((module) => ({ default: module.PairingStartPage })));
const PairingSessionPage = lazy(() => import('./pages/Pairing').then((module) => ({ default: module.PairingSessionPage })));
const LinksPage = lazy(() => import('./pages/Links').then((module) => ({ default: module.LinksPage })));
const SettingsPage = lazy(() => import('./pages/Settings').then((module) => ({ default: module.SettingsPage })));

export function App({ launch }: { launch?: LaunchContext }) {
  const { t } = useTranslation();
  const { session, incoming } = useManagementSession(launch);
  if (session.isPending) return <Center h="100%"><Loader size="sm" aria-label={t('status.connecting')} /></Center>;
  if (session.error) return <Center h="100%" p="md"><Stack maw={440}><LanguageMenu /><ErrorNotice error={session.error} /><Button variant="default" onClick={() => void session.refetch()}>{t('status.reconnect')}</Button></Stack></Center>;
  if (!session.data?.authenticated) return <AuthPage />;
  return <LocalManagement value={session.data.local}>
    <ApplicationShell local={session.data.local} launch={incoming} />
  </LocalManagement>;
}

function ApplicationShell({ local, launch }: { local: boolean; launch?: LaunchContext }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const location = useLocation();
  const navigate = useNavigate();
  const node = useQuery({ ...nodeQuery, refetchInterval: sampleInterval });
  const inbox = useInvitationInbox(launch?.invitation);
  const [renaming, setRenaming] = useState(false);
  const logout = useSessionChange(async () => { await read(api.DELETE('/api/v1/session')); });
  const toggle = useCommand((enabled: boolean) => setForwarding(client, enabled));
  const workspace = location.pathname === '/';
  const monitor = workspace ? workspaceMonitorUrl(new URLSearchParams(location.search), node.data?.service_connections ?? []) : '/links';
  const settings = location.pathname === '/settings';
  const workspacePosition = useRef({ url: '/', scroll: 0, search: '' });
  const disconnected = Boolean(node.error);
  const operationError = logout.error ?? toggle.error;
  const notice = operationError ? <ErrorNotice error={operationError} />
    : node.data?.runtime === 'failed' && node.data.last_error ? <ErrorNotice detail={node.data.last_error} /> : null;
  const runtime = node.data?.runtime;
  const resume = workspace && forwardingAction(runtime) === 'start';
  const enabled = runtime === 'running' || runtime === 'waiting';
  const waiting = runtime === 'waiting' && !settings;
  const status = disconnected || !runtime ? t('status.busy') : {
    running: node.data?.mobile_network === 'cellular' ? t('network.runningMobile') : t('status.running'),
    waiting: t('status.waiting'), starting: t('status.starting'), stopping: t('status.pausing'), stopped: t('status.paused'), failed: t('status.failed'),
  }[runtime];
  const controls = <div className="node-controls">
    <Menu position="bottom-end" withinPortal>
      <Menu.Target>
        <UnstyledButton className="node-profile" aria-label={local ? t('node.actions') : t('node.managedActions')} aria-description={status}>
          <IconDeviceLaptop className="node-icon" size={19} />
          <span className="node-info">
            <Text span className="node-name" title={node.data?.name}>{local ? node.data?.name ?? 'Locall' : t('node.managing', { name: node.data?.name ?? 'Locall' })}</Text>
            <Text span className="node-status" data-state={!disconnected && runtime}><span className="status-dot" />{status}</Text>
          </span>
          <IconChevronDown size={14} />
        </UnstyledButton>
      </Menu.Target>
      <Menu.Dropdown>
        <Menu.Item leftSection={enabled ? <IconPlayerPause size={16} /> : <IconPlayerPlay size={16} />}
          disabled={!runtime || runtime === 'starting' || runtime === 'stopping' || toggle.isPending}
          onClick={() => toggle.mutate(!enabled)}>{enabled ? t('node.pause') : runtime === 'failed' ? t('node.retry') : t('node.start')}</Menu.Item>
        <Menu.Item leftSection={<IconPencil size={16} />} disabled={!node.data} onClick={() => setRenaming(true)}>{t('device.rename')}</Menu.Item>
        {!local && <Menu.Item leftSection={<IconLogout size={16} />} disabled={logout.isPending} onClick={() => logout.mutate()}>{t('auth.signOut')}</Menu.Item>}
      </Menu.Dropdown>
    </Menu>
    {workspace && <Tooltip label={t('monitor.title')}>
      <ActionIcon component={Link} to={monitor} state={{ back: true }} variant="subtle" color="gray"
        aria-label={t('monitor.title')}><IconActivity size={20} /></ActionIcon>
    </Tooltip>}
    {settings ? <LanguageMenu /> : <ActionIcon component={Link} to="/settings" state={{ back: true }} variant="subtle" color="gray" aria-label={t('common.settings')}><IconSettings size={20} /></ActionIcon>}
  </div>;
  return <div className="app-viewport">
    {!workspace && <header className="app-header"><div className="header-inner">
      <ActionIcon variant="subtle" color="gray" aria-label={t(location.state?.back ? 'nav.previous' : 'nav.back')}
        onClick={() => location.state?.back ? navigate(-1) : navigate(workspacePosition.current.url)}><IconArrowLeft size={20} /></ActionIcon>
      {controls}
    </div></header>}
    {(disconnected || resume || waiting || inbox.visible || notice) && <Stack className="app-notices" gap="sm">
      {disconnected
        ? <Alert color="yellow"><Group justify="space-between"><Text size="sm">{t('node.unreachable')}</Text><Button variant="subtle" size="compact-sm" loading={node.isFetching} onClick={() => void node.refetch()}>{t('node.reconnect')}</Button></Group></Alert>
        : waiting && !notice ? <Group justify="space-between" gap="xs" className="resume-forwarding">
          <Text size="sm" role="status">{t('network.waiting')}</Text>
          <Button variant="light" component={Link} to="/settings?view=network" state={{ back: true }}>{t('network.egress')}</Button>
        </Group> : resume ? <Group justify="space-between" wrap="nowrap" gap="sm" className="resume-forwarding">
          {notice ?? <Text size="sm">{status}</Text>}
          <Button variant="light" loading={toggle.isPending} onClick={() => toggle.mutate(true)}>{runtime === 'failed' ? t('node.retry') : t('node.start')}</Button>
        </Group> : notice}
      {inbox.visible && <Alert px="sm" py={4}>
        <Group wrap="nowrap" gap="xs">
          <Text size="sm" className="row-content">{t('pair.received')}</Text>
          <Button size="compact-sm" variant="subtle" onClick={inbox.open}>{t('common.view')}</Button>
          <ActionIcon variant="subtle" color="gray" aria-label={t('pair.dismiss')} onClick={inbox.dismiss}><IconX size={17} /></ActionIcon>
        </Group>
      </Alert>}
    </Stack>}
    <main className={workspace ? 'app-route' : 'app-route detail-scroll'} key={location.pathname}>
      <div className={workspace ? 'workspace-root' : 'page'}>
        <Suspense fallback={<LoadingRows />}><Routes>
          <Route path="/" element={<WorkspacePage position={workspacePosition.current} controls={controls} />} />
          <Route path="/devices/:id" element={<DeviceDetailPage />} />
          <Route path="/pair" element={<PairingStartPage onAccepted={inbox.finish} />} />
          <Route path="/pair/:id" element={<PairingSessionPage />} />
          <Route path="/links" element={<LinksPage />} />
          <Route path="/settings" element={<SettingsPage local={local} />} />
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes></Suspense>
      </div>
    </main>
    {renaming && node.data && <DeviceNameDialog name={node.data.name} onClose={() => setRenaming(false)} />}
  </div>;
}
