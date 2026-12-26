import { useForm, type UseFormInput } from '@mantine/form';
import { useDidUpdate } from '@mantine/hooks';
import { useTranslation } from 'react-i18next';

export function useLocalizedForm<Values extends Record<string, unknown>>(options: UseFormInput<Values>) {
  const { i18n } = useTranslation();
  const form = useForm<Values>(options);
  // Mantine stores rendered validation messages. Refresh only the fields
  // already showing an error, without exposing untouched fields or resetting drafts.
  useDidUpdate(() => {
    for (const path of Object.keys(form.errors)) void form.validateField(path);
  }, [i18n.resolvedLanguage]);
  return form;
}
