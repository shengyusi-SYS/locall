import { createTheme } from '@mantine/core';
import { t } from './i18n';

const clearButtonProps = () => ({ 'aria-label': t('common.clear') });

export const theme = createTheme({
  primaryColor: 'blue', primaryShade: 7, defaultRadius: 'md',
  fontFamily: '-apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif',
  fontSizes: { xs: '0.8125rem', sm: '0.875rem', md: '1rem' },
  headings: { fontWeight: '600', sizes: { h1: { fontSize: '1.75rem', lineHeight: '1.3' }, h2: { fontSize: '1.125rem', lineHeight: '1.4' } } },
  radius: { sm: '0.375rem', md: '0.625rem', lg: '1rem' },
  colors: {
    dark: ['#e6eefb', '#c2cee0', '#a3b4cc', '#879bb9', '#485e79', '#304158', '#233249', '#162235', '#111c2e', '#0d1625'],
    gray: ['#f6f9fd', '#eff3f9', '#dfe7f2', '#cbd7e8', '#a6b5cb', '#7588a2', '#586980', '#435774', '#2d4260', '#101f38'],
    // Keep white labels legible on filled controls in either scheme.
    blue: ['#eff5fe', '#e1edff', '#c7ddff', '#9ac6ff', '#78b1ff', '#5297ff', '#327ffc', '#1467e5', '#1054c2', '#103f91'],
    teal: ['#edfaf5', '#d9f4e9', '#afe8d5', '#84dcbc', '#61ccad', '#41ba99', '#229879', '#087456', '#066047', '#084b3b'],
  },
  components: {
    SegmentedControl: { defaultProps: { withItemsBorders: false } },
    Button: { defaultProps: { size: 'sm', fw: 600 } },
    ActionIcon: { defaultProps: { size: 'lg' } },
    Input: { styles: { input: { minHeight: 44, fontSize: 16, border: 0, backgroundColor: 'var(--surface-muted)' } } },
    InputWrapper: { styles: { label: { marginBottom: 8, color: 'var(--ink)', fontSize: 14, fontWeight: 500 }, description: { marginBottom: 8, color: 'var(--mantine-color-dimmed)', fontSize: 13 } } },
    TextInput: { defaultProps: { size: 'md' } },
    PasswordInput: { defaultProps: () => ({ size: 'md', visibilityToggleButtonProps: { 'aria-label': t('auth.showPassword') } }) },
    NumberInput: { defaultProps: { size: 'md', hideControls: true } },
    Select: { defaultProps: () => ({ size: 'md', allowDeselect: false, clearButtonProps: clearButtonProps() }) },
    Autocomplete: { defaultProps: () => ({ clearButtonProps: clearButtonProps() }) },
    Textarea: { defaultProps: { size: 'md' } },
    Paper: { defaultProps: { radius: 'md' } },
    Modal: { defaultProps: { padding: 'xl', radius: 'lg', overlayProps: { backgroundOpacity: 0.24, blur: 2 }, transitionProps: { duration: 150 } } },
    Menu: { defaultProps: { radius: 'md', shadow: 'md' } },
    Tooltip: { defaultProps: { withArrow: true, openDelay: 400 } },
  },
});
