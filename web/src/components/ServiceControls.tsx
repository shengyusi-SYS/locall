import { lazy, useDeferredValue, type FC } from 'react';
import { Skeleton } from '@mantine/core';
import { useTranslation } from 'react-i18next';
import { FormModal, LoadingRows } from './shared';

function lazyControl<Props extends object>(load: () => Promise<{ default: FC<Props> }>, Pending: FC<Props>) {
  const Control = lazy(load);
  return function ServiceControl(props: Props) {
    // Keep the page interactive and replace the placeholder as soon as the module loads.
    const View = useDeferredValue<FC<Props>>(Control, Pending);
    return <View {...props} />;
  };
}

function PendingDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  return <FormModal opened title={t('common.loading')} onClose={onClose}><LoadingRows /></FormModal>;
}

export const ServiceForm = lazyControl(() => import('./ServiceForm'), PendingDialog);
export const ServiceShareDialog = lazyControl(() => import('./ServiceShareDialog'), PendingDialog);
export const EntryPortDialog = lazyControl(() => import('./EntryPortDialog'), PendingDialog);
export const PortConflictsDialog = lazyControl(() => import('./PortConflictsDialog'), PendingDialog);
export const ServiceTransportTuning = lazyControl(
  async () => ({ default: (await import('./TransportTuning')).ServiceTransportTuning }),
  () => <Skeleton h={48} />,
);
