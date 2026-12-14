import { Want } from '@kit.AbilityKit';
import { formBindingData, FormExtensionAbility, formInfo, formProvider } from '@kit.FormKit';
import { addForm, bindingFor, closeFd, readCard, removeForm } from '../model/Card';

// The home screen card. It shows what the app last wrote (card.json); the app
// pushes new data to every recorded card when the song or play state changes.
// Buttons reach the app through 'call' events (see EntryAbility).
export default class EntryFormAbility extends FormExtensionAbility {
  onAddForm(want: Want): formBindingData.FormBindingData {
    const dir = this.context.filesDir;
    const id = want.parameters?.[formInfo.FormParam.IDENTITY_KEY];
    if (typeof id === 'string' || typeof id === 'number') {
      addForm(dir, String(id));
    }
    return bindingFor(dir, readCard(dir)).data;
  }

  onUpdateForm(formId: string): void {
    const dir = this.context.filesDir;
    const binding = bindingFor(dir, readCard(dir));
    formProvider.updateForm(formId, binding.data)
      .catch(() => {})
      .finally(() => closeFd(binding.fd));
  }

  onRemoveForm(formId: string): void {
    removeForm(this.context.filesDir, formId);
  }

  onFormEvent(_formId: string, _message: string): void {
    // The card uses 'call' and 'router' events only.
  }
}
