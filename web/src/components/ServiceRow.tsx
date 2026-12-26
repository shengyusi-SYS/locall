import { useTranslation } from 'react-i18next';
import type { ReactNode } from 'react';
import { Group, Text, Title, UnstyledButton } from '@mantine/core';
import type { ServiceSummary } from '../serviceCatalog';
import { ServiceIcon } from './shared';

export function ServiceSection({ title, count, provided = false, action, children }: {
  title: string; count: number; provided?: boolean; action?: ReactNode; children: ReactNode;
}) {
  const { t } = useTranslation();
  return <section aria-label={title} className="service-list">
    <div className="service-columns service-head">
      <Group gap={8} wrap="nowrap">
        <Title order={2}>{title}</Title>
        {count > 0 && <Text className="section-count" size="xs">{count}</Text>}
        {action}
      </Group>
      <Text size="xs" c="dimmed" className="row-address">{provided ? t('service.address') : t('entry.address')}</Text>
    </div>
    {children}
  </section>;
}

export function ServiceRow({ summary, program, icon, selected, onClick, children }: {
  summary: ServiceSummary; program?: boolean; icon?: string; selected?: boolean; onClick: () => void; children?: ReactNode;
}) {
  const { t } = useTranslation();
  const { name, description, address, status, issue, active, web } = summary;
  const subtitle = [description, status].filter(Boolean).join(' · ');
  return <div className="service-row" data-issue={issue || undefined} data-selected={selected || undefined}>
    <UnstyledButton className="service-columns service-summary" aria-label={t('service.details', { name })}
      aria-expanded={selected} aria-description={[subtitle, address].filter(Boolean).join(' ')} onClick={onClick}>
      <span className="row-identity">
        <ServiceIcon web={web} program={program} src={icon} />
        <span className="row-content">
          <Text span className="row-title" title={name}>{name}</Text>
          {subtitle && <Text span size="xs" c={issue ? 'orange' : active ? 'teal' : 'dimmed'} className="row-description">{subtitle}</Text>}
        </span>
      </span>
      <Text span size="xs" className="row-address mono" title={address}>{address}</Text>
    </UnstyledButton>
    <div className="row-actions">{children}</div>
  </div>;
}
