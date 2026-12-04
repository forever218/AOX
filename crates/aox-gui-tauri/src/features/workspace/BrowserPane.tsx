import { ArrowLeft, ArrowRight, ChevronDown, Globe, MoreHorizontal, MousePointer2, RotateCw } from 'lucide-react'
import { IconButton } from '../../components/ui/Button'
import { t } from '../../i18n/en'

export function BrowserPane() {
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-[var(--toolbar-h)] shrink-0 items-center gap-[calc(var(--space)*0.5)] border-b border-subtle px-[var(--gap-1)]">
        <IconButton label={t.back} disabled>
          <ArrowLeft size={15} />
        </IconButton>
        <IconButton label={t.forward} disabled>
          <ArrowRight size={15} />
        </IconButton>
        <IconButton label="Reload" disabled>
          <RotateCw size={14} />
        </IconButton>
        <IconButton label="Pick element" disabled>
          <MousePointer2 size={14} />
        </IconButton>
        <span className="flex min-w-0 flex-1 items-center gap-[var(--gap-1)] px-[var(--gap-1)] text-sm-ui text-secondary">
          <Globe size={14} className="shrink-0 text-tertiary" />
          <span className="truncate">{t.browser}</span>
          <ChevronDown size={12} className="text-tertiary" />
        </span>
        <IconButton label={t.more} disabled>
          <MoreHorizontal size={15} />
        </IconButton>
      </div>
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-block)] text-center">
        <Globe size={32} className="text-tertiary" />
        <div className="text-lg-ui font-medium text-primary">{t.browseWithAox}</div>
        <p className="max-w-[calc(var(--space)*65)] text-sm-ui leading-[1.45] text-secondary">{t.browserEmpty}</p>
        <span className="text-sm-ui text-tertiary">
          {t.detectDevServer}
        </span>
        <span className="text-xs-ui text-tertiary">(not available in this build)</span>
      </div>
    </div>
  )
}
