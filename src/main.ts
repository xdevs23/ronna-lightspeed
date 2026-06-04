import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import router from './router'
import '@fontsource/iosevka/400.css'
import '@fontsource/iosevka/500.css'
import '@fontsource/iosevka/600.css'
import './style.css'
import { registerProviderDialog } from './composables/useProviderDialogs'
import KimiAuthDialog from './components/dialogs/KimiAuthDialog.vue'

registerProviderDialog('kimi-for-coding', 'auth', KimiAuthDialog)

const app = createApp(App)
app.use(createPinia())
app.use(router)
app.mount('#app')
