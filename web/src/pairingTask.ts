import type { components } from './api/schema';
import { t } from './i18n';

export function pairingTask(pairing: components['schemas']['Pairing']) {
  const completed = pairing.state === 'completed';
  const waiting = pairing.local_confirmed && !completed;
  const status = completed ? t('pair.done') : waiting
    ? t(pairing.remote_confirmed ? 'pair.completing' : 'pair.waitConfirm')
    : t(pairing.remote_confirmed ? 'pair.yourTurn' : 'pair.pending');
  return { completed, waiting, status };
}
