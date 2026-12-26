import { useTranslation } from 'react-i18next';
import { formats } from '../i18n';
import { useEffect, useRef, useState } from 'react';
import { Accordion, Alert, Button, FileButton, Group, Paper, SegmentedControl, Stack, Switch, Text, Textarea } from '@mantine/core';
import { invitationLink, useInvitationInput, type ReceivedInvitation } from '../invitationInput';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useLocation, useNavigate, useParams } from 'react-router-dom';
import { IconPhoto, IconScan } from '@tabler/icons-react';
import { api, ApiError, read } from '../api/client';
import { nodeQuery, devicesQuery, pairingsQuery, startForwarding } from '../api/queries';
import type { components } from '../api/schema';
import { capabilities, CapabilityError, isCapabilityCancellation } from '../capabilities';
import { EmptyState, ErrorNotice, Identity, LoadingRows, PageHeader, shortId, useCommand } from '../components/shared';
import { ServiceForm } from '../components/ServiceControls';
import { QrCameraDialog } from '../components/QrCameraDialog';
import { NearbyPairing } from '../components/NearbyPairing';
import { InviteCode } from '../components/InviteCode';
import { ServiceOffer } from '../components/ServiceOffer';
import { pairingTask } from '../pairingTask';
import { defaultDirectPort } from '../networkDraft';

function useExpired(expiresAt?: number) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!expiresAt) return;
    const timer = window.setTimeout(() => setNow(Date.now()), expiresAt - Date.now());
    return () => window.clearTimeout(timer);
  }, [expiresAt]);
  return expiresAt !== undefined && expiresAt <= now;
}

const sharePrefix = 'locall://invite/share/';

type MediaSource = 'camera' | 'image' | 'nfc';

type InvitationProps = { onAccepted: (value: string) => void };

export function PairingStartPage({ onAccepted }: InvitationProps) {
  const location = useLocation();
  return <InvitationPanel key={location.key} onAccepted={onAccepted} incoming={location.state} />;
}

function InvitationPanel({ incoming, onAccepted }: InvitationProps & { incoming?: ReceivedInvitation }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const navigate = useNavigate();
  const [mode, setMode] = useState('use');
  const [lan, setLan] = useState(false);
  const [text, setText] = useState(incoming?.invitation ?? '');
  const [cameraOpen, setCameraOpen] = useState(false);
  const resetFile = useRef<() => void>(null);
  const handled = useRef(false);
  const node = useQuery(nodeQuery);
  const runtime = node.data?.runtime;
  const stopped = runtime === 'stopped' || runtime === 'failed';
  const ready = stopped || runtime === 'running';
  const create = useMutation({ mutationFn: async (body: components['schemas']['InvitationRequest']) => {
    await startForwarding(client);
    return read(api.POST('/api/v1/invitations', { body }));
  } });
  const invitation = create.data;
  const offerLan = !lan && create.error instanceof ApiError && create.error.detail.code === 'INVITE_NOT_READY';
  const expired = useExpired(invitation?.expires_at);
  const pairings = useQuery({
    ...pairingsQuery({ invitation_id: invitation?.id }), enabled: mode === 'send' && Boolean(invitation) && !expired, refetchInterval: 2000,
  });
  const revoke = useCommand((invitation_id: string) =>
    read(api.DELETE('/api/v1/invitations/{invitation_id}', { params: { path: { invitation_id } } })), create.reset);
  const begin = useMutation({
    mutationFn: async (body: components['schemas']['PairingRequest']) => {
      await startForwarding(client);
      if (body.invitation?.startsWith(sharePrefix)) {
        const invitation = body.invitation;
        const offer = await read(api.POST('/api/v1/share-links/preview', { body: { invitation } }));
        return { invitation, offer };
      }
      return { pairing: await read(api.POST('/api/v1/pairings', { body })) };
    },
    onSuccess: ({ pairing }, body) => {
      if (!pairing) return;
      if (body.invitation) onAccepted(body.invitation);
      navigate(`/pair/${pairing.id}`, { replace: true });
    },
  });
  const input = text.trim();
  const byAddress = input.length > 0 && !input.includes('://');
  const link = invitationLink(input) ?? input;
  const acceptRead = (value?: string | null) => {
    if (!value) return;
    setText(value);
    const invitation = invitationLink(value);
    if (runtime === 'running' && invitation) begin.mutate({ invitation });
  };
  const readMedia = useMutation({
    mutationFn: async ({ source, file }: { source: MediaSource; file?: File }) =>
      source === 'image' ? capabilities.readQrImage(file)
        : source === 'camera' ? window.locallHost?.scanQr?.() : window.locallHost?.readNfc?.(),
    onSuccess: acceptRead,
  });
  const receiving = begin.isPending || readMedia.isPending || cameraOpen;
  const receive = (source: MediaSource, file?: File) => {
    begin.reset();
    if (source === 'camera' && !window.locallHost?.scanQr) {
      readMedia.reset();
      setCameraOpen(true);
    } else readMedia.mutate({ source, file });
  };
  const generate = (sameNetwork = lan) => {
    setLan(sameNetwork);
    create.mutate({ lan: sameNetwork });
  };
  useEffect(() => {
    if (!ready || handled.current) return;
    handled.current = true;
    if (incoming?.image) receive('image', incoming.image);
    else acceptRead(incoming?.invitation);
  }, [ready, runtime]);
  useEffect(() => {
    const pairing = pairings.data?.[0];
    if (mode === 'send' && pairing) navigate(`/pair/${pairing.id}`, { replace: true });
  }, [pairings.data, mode, navigate]);

  const editText = (value: string) => {
    setText(value);
    begin.reset();
    readMedia.reset();
  };
  useInvitationInput(mode === 'use' && !receiving && !begin.data?.offer ? ({ image, invitation }) => {
    if (image) receive('image', image);
    else if (invitation) editText(invitation);
  } : undefined);

  if (begin.data?.offer) return <ServiceOffer offer={begin.data.offer} invitation={begin.data.invitation} onAccepted={onAccepted}
    onCancel={() => editText('')} />;

  const imageButton = {
    variant: capabilities.camera ? 'default' : 'filled', px: 'xs', h: 52, disabled: receiving,
    loading: readMedia.isPending && readMedia.variables.source === 'image',
    leftSection: <IconPhoto size={18} stroke={1.6} />,
  };
  return <div className="page-narrow">
    <PageHeader title={t('pair.method')} />
    <Paper className="pairing-panel"><Stack gap="lg">
      <SegmentedControl fullWidth aria-label={t('pair.method')} value={mode} onChange={setMode}
        disabled={receiving || create.isPending || revoke.isPending}
        data={[{ value: 'use', label: t('pair.accept') }, { value: 'send', label: t('pair.send') }]} />
      {mode === 'use' ? <>
        <Group grow gap="sm">
          {capabilities.camera && <Button px="xs" h={52} leftSection={<IconScan size={20} stroke={1.7} />}
            onClick={() => receive('camera')} disabled={receiving}>{t('pair.scan')}</Button>}
          {capabilities.image && (window.locallHost?.readQrImage
            ? <Button {...imageButton} onClick={() => receive('image')}>{t('pair.image')}</Button>
            : <FileButton resetRef={resetFile} accept="image/*" onChange={(file) => { if (file) receive('image', file); resetFile.current?.(); }}>
              {(props) => <Button {...props} {...imageButton}>{t('pair.image')}</Button>}
            </FileButton>)}
        </Group>
        {capabilities.nfc && <Button variant="default" onClick={() => receive('nfc')} disabled={receiving}>{t('pair.nfc')}</Button>}
        <Textarea label={t('pair.link')} placeholder={t('pair.placeholder')} minRows={2} autosize maxRows={5}
          inputWrapperOrder={['label', 'input', 'description', 'error']}
          description={byAddress ? t('pair.addressHint', { port: defaultDirectPort }) : undefined}
          spellCheck={false} autoComplete="off" autoCapitalize="off" disabled={receiving} value={text}
          onChange={(event) => editText(event.currentTarget.value)} />
        {readMedia.error && !isCapabilityCancellation(readMedia.error) && <Alert color="red" role="alert">
          {readMedia.error instanceof CapabilityError ? readMedia.error.message : t('pair.readFailed')}
          {window.locallHost?.openSettings && <Button variant="subtle" size="compact-sm" onClick={() => void window.locallHost?.openSettings?.()}>{t('common.openSettings')}</Button>}
        </Alert>}
        {input && <Button onClick={() => begin.mutate(byAddress ? { address: input } : { invitation: link })}
          loading={begin.isPending} disabled={!ready || readMedia.isPending || cameraOpen}>
          {stopped ? t('pair.startContinue') : byAddress ? t('pair.byAddress') : link.startsWith(sharePrefix) ? t('sharing.preview') : t('pair.verify')}
        </Button>}
        {!input && node.data && <NearbyPairing id={node.data.device_id} running={runtime === 'running'}
          disabled={!ready || receiving} pending={begin.isPending ? begin.variables?.nearby_peer_id : undefined}
          connect={(nearby_peer_id) => begin.mutate({ nearby_peer_id })} />}
        <ErrorNotice error={begin.error} />
      </> : <>
        {(!invitation || expired) && !offerLan && <Switch label={t('pair.lan')} checked={lan} disabled={create.isPending}
          onChange={(event) => { setLan(event.currentTarget.checked); create.reset(); }} />}
        {!invitation || expired ? <>
          {expired && <Text size="sm" c="dimmed">{t('pair.expired')}</Text>}
          {offerLan && <Stack gap="xs" align="start">
            <Text size="sm" c="dimmed" role="status">{t('pair.inviteUnavailable')}</Text>
            <Button variant="light" onClick={() => generate(true)} disabled={!ready}>{t('pair.useLan')}</Button>
          </Stack>}
          <Button onClick={() => generate()} variant={offerLan ? 'default' : 'filled'} disabled={!ready} loading={create.isPending}>
            {stopped ? t('pair.startCreate') : expired ? t('pair.regenerate') : create.isError ? t('common.retry') : t('pair.generate')}
          </Button>
        </> : <>
          <InviteCode invitation={invitation.text} lan={lan} description={t('pair.expires', { time: formats.time(invitation.expires_at) })} />
          <Button variant="subtle" color="gray" onClick={() => revoke.mutate(invitation.id)} loading={revoke.isPending}>{t('pair.revoke')}</Button>
        </>}
        <ErrorNotice error={(offerLan ? null : create.error) ?? revoke.error ?? pairings.error} />
      </>}
      <ErrorNotice error={node.error} />
    </Stack></Paper>
    {cameraOpen && <QrCameraDialog onClose={() => setCameraOpen(false)} onRead={(value) => { setCameraOpen(false); acceptRead(value); }} />}
  </div>;
}

export function PairingSessionPage() {
  const { t } = useTranslation();
  const { id = '' } = useParams();
  const client = useQueryClient();
  const navigate = useNavigate();
  const pairing = useQuery({ queryKey: ['pairing', id], queryFn: () => read(api.GET('/api/v1/pairings/{pairing_id}', { params: { path: { pairing_id: id } } })), refetchInterval: (query) => {
    const current = query.state.data;
    return current && ['cancelled', 'expired', 'completed'].includes(current.state) ? false : 2000;
  } });
  const node = useQuery(nodeQuery);
  const devices = useQuery(devicesQuery);
  const [granting, setGranting] = useState(false);
  const current = pairing.data;
  const expired = useExpired(current?.expires_at);
  const stopped = Boolean(node.data && node.data.runtime !== 'running');
  const confirmation = useCommand(async () => {
    await startForwarding(client);
    const result = await read(api.POST('/api/v1/pairings/{pairing_id}/confirm', { params: { path: { pairing_id: id } } }));
    client.setQueryData(['pairing', id], result);
  });
  const cancel = useCommand(() => read(api.DELETE('/api/v1/pairings/{pairing_id}', { params: { path: { pairing_id: id } } })));
  const task = current && pairingTask(current);
  const completed = task?.completed;
  useEffect(() => {
    if (completed) void client.invalidateQueries({ queryKey: ['devices'] });
  }, [completed, client]);

  if (pairing.isPending) return <LoadingRows />;
  if (!current || !task) return <Stack><ErrorNotice error={pairing.error} />
    <Button component={Link} to="/pair" replace variant="light">{t('status.reconnect')}</Button>
  </Stack>;
  if (current.state === 'expired' || current.state === 'cancelled' || (!completed && !current.local_committed && expired)) {
    return <EmptyState title={current.state === 'cancelled' ? t('pair.cancelled') : t('pair.sessionExpired')}
      action={<Button component={Link} to="/pair" replace variant="light">{t('pair.restart')}</Button>} />;
  }
  const title = completed ? task.status : t('pair.verifyDevice');
  const device = devices.data?.find((device) => device.peer_id === current.peer_id)?.name ?? current.peer_name ?? shortId(current.peer_id);
  return <div className="page-narrow">
    <PageHeader title={title} />
    <Paper className="pairing-panel"><Stack gap="lg" style={{ overflowWrap: 'anywhere' }}>
      <ErrorNotice error={pairing.error} />
      <Group justify="space-between">
        <Stack gap={4} className="row-content">
          <Text size="sm" c="dimmed">{t('pair.peer')}</Text>
          <Text fw={600}>{device}</Text>
        </Stack>
        {!completed && !task.waiting && current.remote_confirmed && <Text size="sm" c="teal">{task.status}</Text>}
      </Group>
      {!completed ? <>
        <Text size="sm" c="dimmed" ta="center">{t('pair.compare')}</Text>
        <div className="verification-code mono" aria-label={t('pair.code', { code: current.code })}>
          {current.code.replace(/[\s-]/g, '').toUpperCase().match(/.{1,4}/g)?.join(' ')}
        </div>
        {task.waiting && <Text size="sm" ta="center" role="status">{task.status}</Text>}
        <ErrorNotice error={confirmation.error ?? cancel.error} />
        <Group className="pairing-actions">
          <Button variant="default" color="gray" disabled={confirmation.isPending || current.local_committed}
            loading={cancel.isPending} onClick={() => cancel.mutate(undefined)}>{t('pair.mismatch')}</Button>
          <Button disabled={current.local_confirmed || cancel.isPending} loading={confirmation.isPending} onClick={() => confirmation.mutate(undefined)}>
            {current.local_confirmed ? t('pair.confirmed') : stopped ? t('pair.startConfirm') : t('pair.confirm')}
          </Button>
        </Group>
        <Accordion><Accordion.Item value="identity">
          <Accordion.Control>{t('device.id')}</Accordion.Control>
          <Accordion.Panel><Stack gap="sm">
            <Text size="sm">{node.data?.name ?? t('common.local')}</Text>{node.data && <Identity id={node.data.device_id} />}
            <Text size="sm">{t('common.remote')}</Text><Text className="mono" size="xs">{current.peer_id}</Text>
          </Stack></Accordion.Panel>
        </Accordion.Item></Accordion>
      </> : <Stack gap="xs">
        <Button component={Link} replace to={`/?peer=${current.peer_id}`}>{t('pair.viewServices')}</Button>
        <Button variant="default" onClick={() => setGranting(true)}>{t('pair.shareLocal')}</Button>
      </Stack>}
    </Stack></Paper>
    {granting && <ServiceForm peerId={current.peer_id} onClose={() => setGranting(false)}
      onCreated={(target) => navigate(target, { replace: true })} />}
  </div>;
}
