import type { Config } from 'tailwindcss'

export default {
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    extend: {
      colors: {
        canvas: 'var(--bg-canvas)',
        sidebar: 'var(--bg-sidebar)',
        pane: 'var(--bg-pane)',
        raised: 'var(--bg-raised)',
        hover: 'var(--bg-hover)',
        selected: 'var(--bg-selected)',
        popover: 'var(--bg-popover)',
        inline: 'var(--bg-inline-code)',
        subtle: 'var(--border-subtle)',
        border: 'var(--border-default)',
        strong: 'var(--border-strong)',
        primary: 'var(--text-primary)',
        secondary: 'var(--text-secondary)',
        tertiary: 'var(--text-tertiary)',
        accent: 'var(--accent-focus)',
        mode: 'var(--accent-mode)',
        brand: 'var(--brand)',
        add: 'var(--diff-add)',
        del: 'var(--diff-del)',
      },
      fontFamily: {
        ui: 'var(--font-ui)',
        prose: 'var(--font-prose)',
        mono: 'var(--font-mono)',
      },
      borderRadius: {
        sm: 'var(--r-sm)',
        md: 'var(--r-md)',
        lg: 'var(--r-lg)',
        xl: 'var(--r-xl)',
      },
      boxShadow: {
        popover: 'var(--shadow-popover)',
      },
      height: {
        titlebar: 'var(--titlebar-h)',
      },
      width: {
        sidebar: 'var(--sidebar-w)',
      },
    },
  },
  plugins: [],
} satisfies Config
