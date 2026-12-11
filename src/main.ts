import { createApp } from 'vue'
import App from './App.vue'
import './assets/main.css'

document.addEventListener('contextmenu', (e) => {
  e.preventDefault()
})

createApp(App).mount('#app')
