import {
  WlButton,
  WlCommandPalette,
  WlConfig,
  WlConfirmationService,
  WlCopyButton,
  WlDataTable,
  WlDialog,
  WlDrawer,
  WlEmpty,
  WlInput,
  WlKbd,
  WlPill,
  WlRelativeTime,
  WlSegmented,
  WlSelect,
  WlSkeleton,
  WlSwitch,
  WlTabs,
  WlTag,
  WlTimeline,
  WlToast,
  WlToastService,
  WlVirtualList,
  wlLocaleEn,
} from 'legato-ui'
import { Icon } from '#components'
import { createLegatoIcons } from '../utils/legatoIcons'

const LEGATO_COMPONENTS = {
  WlButton,
  WlCommandPalette,
  WlCopyButton,
  WlDataTable,
  WlDialog,
  WlDrawer,
  WlEmpty,
  WlInput,
  WlKbd,
  WlPill,
  WlRelativeTime,
  WlSegmented,
  WlSelect,
  WlSkeleton,
  WlSwitch,
  WlTabs,
  WlTag,
  WlTimeline,
  WlToast,
  WlVirtualList,
} as const

export default defineNuxtPlugin((nuxtApp) => {
  nuxtApp.vueApp.use(WlConfig, { locale: wlLocaleEn, icons: createLegatoIcons(Icon) })
  nuxtApp.vueApp.use(WlToastService)
  nuxtApp.vueApp.use(WlConfirmationService)
  for (const [name, component] of Object.entries(LEGATO_COMPONENTS)) {
    nuxtApp.vueApp.component(name, component)
  }
})
