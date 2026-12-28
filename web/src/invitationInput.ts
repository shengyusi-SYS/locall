import { useCallback, useEffect, useEffectEvent, useState } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';
import { invitationKey, invitationLink } from './invitations';
import { useWindowEvent } from '@mantine/hooks';

export type ReceivedInvitation = { invitation?: string; image?: File };

// Keep a native invitation until pairing starts, a service is claimed, or the user dismisses it.
export function useInvitationInbox(launch?: string | null) {
  const location = useLocation();
  const navigate = useNavigate();
  const [items, setItems] = useState<string[]>([]);
  const [opened, setOpened] = useState<string>();
  const invitation = items[0];
  const receive = useCallback((text: string) => {
    const key = invitationKey(text);
    setItems((pending) => pending.some((item) => invitationKey(item) === key) ? pending : [...pending, text]);
  }, []);
  const onDelivery = useEffectEvent((text: string) => {
    if (location.pathname === '/' && opened === text) setOpened(undefined);
    receive(text);
  });
  useEffect(() => { if (launch) receive(launch); }, [launch, receive]);
  useEffect(() => {
    let mounted = true;
    void window.locallHost?.getPendingInvitations?.().then((items) => { if (mounted) items.forEach(receive); }).catch(() => undefined);
    const remove = window.locallHost?.onInvitation?.(onDelivery);
    return () => { mounted = false; remove?.(); };
  }, [receive]);
  const open = useCallback(() => {
    setOpened(invitation);
    navigate('/pair', { state: { invitation, back: true } });
  }, [invitation, navigate]);
  const finish = (value: string) => {
    const key = invitationKey(value);
    const text = items.find((item) => invitationKey(item) === key);
    if (!text) return;
    if (opened === text) setOpened(undefined);
    setItems((queue) => queue.filter((item) => item !== text));
    void window.locallHost?.acknowledgeInvitation?.(text);
  };
  useEffect(() => {
    if (!invitation || location.pathname !== '/' || opened === invitation ||
      document.querySelector('[role="dialog"]') || document.activeElement?.matches('input, textarea')) return;
    open();
  }, [invitation, location.pathname, open, opened]);
  const visible = !!invitation && !(location.pathname === '/pair' && location.state?.invitation === invitation);
  return { visible, open, finish, dismiss: () => { if (invitation) finish(invitation); } };
}

export function useInvitationInput(receive?: (input: ReceivedInvitation) => void) {
  const read = (data: DataTransfer) => {
    if (!receive || document.querySelector('[role="dialog"]')) return false;
    const image = Array.from(data.files).find((file) => file.type.startsWith('image/'));
    const invitation = invitationLink(data.getData('text/plain') || data.getData('text/uri-list'));
    if (image) receive({ image });
    else if (invitation) receive({ invitation });
    else return false;
    return true;
  };
  useWindowEvent('paste', (event) => {
    if (event.target instanceof HTMLInputElement || (event.target instanceof HTMLElement && event.target.isContentEditable)) return;
    if (event.target instanceof HTMLTextAreaElement && !event.clipboardData?.files.length) return;
    if (event.clipboardData && read(event.clipboardData)) event.preventDefault();
  });
  useWindowEvent('dragover', (event) => {
    if (event.dataTransfer?.types.some((type) => ['Files', 'text/uri-list', 'text/plain'].includes(type))) event.preventDefault();
  });
  useWindowEvent('drop', (event) => {
    const data = event.dataTransfer;
    if (data && (read(data) || data.files.length)) event.preventDefault();
  });
}
