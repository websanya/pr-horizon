import { defineComponent, h, type Component } from 'vue'
import { BUNDLED_ICONS, type BundledIcon } from '../constants/icons'

export function createLegatoIcons(iconComponent: Component): Record<BundledIcon, Component> {
  const icons = {} as Record<BundledIcon, Component>
  for (const iconName of BUNDLED_ICONS) {
    icons[iconName] = defineComponent({
      name: 'LegatoIcon',
      inheritAttrs: false,
      setup(_props, { attrs }) {
        return () => h(iconComponent, { ...attrs, name: iconName, mode: 'svg' })
      },
    })
  }
  return icons
}
