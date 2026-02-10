import { createRouter, createWebHistory } from 'vue-router'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    {
      path: '/',
      redirect: '/session',
    },
    {
      path: '/session',
      name: 'session',
      component: () => import('@/components/session/SessionView.vue'),
    },
    {
      path: '/settings',
      name: 'settings',
      component: () => import('@/components/settings/SettingsView.vue'),
    },
  ],
})

export default router
