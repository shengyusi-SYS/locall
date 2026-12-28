import type { components } from './api/schema';
import { t } from './i18n';

type Pairing = components['schemas']['Pairing'];

export function pairingFinished(pairing?: Pick<Pairing, 'state'>) {
  return pairing?.state === 'completed' || pairing?.state === 'expired' || pairing?.state === 'cancelled';
}

export function pairingTask(pairing: Pick<Pairing, 'state' | 'local_committed' | 'remote_confirmed'>, expired = false) {
  // A local countdown only affects the prompt. The node can still report completion.
  const completed = pairing.state === 'completed';
  const closed = !completed && (pairingFinished(pairing) || (expired && !pairing.local_committed));
  const waiting = !closed && pairing.state === 'waiting_peer';
  const status = closed ? t(pairing.state === 'cancelled' ? 'pair.cancelled' : 'pair.sessionExpired')
    : completed ? t('pair.done')
    : waiting ? t(pairing.remote_confirmed ? 'pair.completing' : 'pair.waitConfirm')
    : t(pairing.remote_confirmed ? 'pair.yourTurn' : 'pair.pending');
  return { completed, closed, waiting, status };
}
