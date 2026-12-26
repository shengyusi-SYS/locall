import { Button, Menu } from '@mantine/core';
import { IconLanguage } from '@tabler/icons-react';
import { useTranslation } from 'react-i18next';
import { languages, preference, setLanguage, type LanguagePreference } from '../i18n';

export function LanguageMenu() {
  const { t, i18n } = useTranslation();
  const options = { auto: t('language.system'), ...languages };
  return <Menu position="bottom-end" width={220}>
    <Menu.Target>
      <Button variant="subtle" color="gray" leftSection={<IconLanguage size={18} />}
        aria-label={t('language.title')} aria-description={options[preference]}>
        {languages[i18n.resolvedLanguage as keyof typeof languages]}
      </Button>
    </Menu.Target>
    <Menu.Dropdown>
      <Menu.RadioGroup value={preference} onChange={(value) => setLanguage(value as LanguagePreference)}>
        {Object.entries(options).map(([value, label]) => (
          <Menu.RadioItem key={value} value={value} closeMenuOnClick>
            <span lang={value === 'auto' ? undefined : value}>{label}</span>
          </Menu.RadioItem>
        ))}
      </Menu.RadioGroup>
    </Menu.Dropdown>
  </Menu>;
}
