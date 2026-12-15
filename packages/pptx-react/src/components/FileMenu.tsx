import { FileMenu } from '../../../../shared/react-toolbar/FileMenu';
import { usePptxCommand } from '../commands/hooks';
import { useTranslation } from '../i18n';

export function PptxFileMenu() {
  const { t } = useTranslation();
  const save = usePptxCommand('save');
  return <FileMenu extension="pptx" save={save} t={t} />;
}
