import { FileMenu } from '../../../../shared/react-toolbar/FileMenu';
import { useXlsxCommand } from '../commands/hooks';
import { useTranslation } from '../i18n';

export function XlsxFileMenu() {
  const { t } = useTranslation();
  const save = useXlsxCommand('save');
  return <FileMenu extension="xlsx" save={save} t={t} />;
}
