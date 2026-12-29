import type { ComponentType } from 'react'
import branch from './assets/veyra/icons/branch.svg?raw'
import clock from './assets/veyra/icons/clock.svg?raw'
import deploy from './assets/veyra/icons/deploy.svg?raw'
import environment from './assets/veyra/icons/environment.svg?raw'
import failed from './assets/veyra/icons/failed.svg?raw'
import logs from './assets/veyra/icons/logs.svg?raw'
import rbac from './assets/veyra/icons/rbac.svg?raw'
import ready from './assets/veyra/icons/ready.svg?raw'

/** Fits both the Veyra icons and lucide, which fills in what the kit does not have. */
export type Icon = ComponentType<{ size?: number; className?: string }>

// Inlined, because `currentColor` does not reach into an <img>. The markup is our own, fixed at build time.
const icon = (svg: string): Icon => {
  const inner = { __html: svg.replace(/^<svg[^>]*>|<\/svg>\s*$/g, '') }
  return ({ size = 24, className }) => <svg aria-hidden width={size} height={size} viewBox="0 0 24 24" className={className} dangerouslySetInnerHTML={inner} />
}

export const BranchIcon = icon(branch)
export const ClockIcon = icon(clock)
export const DeployIcon = icon(deploy)
export const EnvironmentIcon = icon(environment)
export const FailedIcon = icon(failed)
export const LogsIcon = icon(logs)
export const RbacIcon = icon(rbac)
export const ReadyIcon = icon(ready)
