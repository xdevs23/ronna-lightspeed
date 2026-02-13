import { createRouter, createWebHistory } from 'vue-router'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    {
      path: '/',
      redirect: '/chat',
    },
    {
      path: '/session',
      name: 'session',
      component: () => import('@/components/session/SessionView.vue'),
    },
    {
      path: '/chat',
      name: 'chat',
      component: () => import('@/components/chat/ChatView.vue'),
    },
    {
      path: '/settings',
      name: 'settings',
      component: () => import('@/components/settings/SettingsView.vue'),
    },
  ],
})

export default router
