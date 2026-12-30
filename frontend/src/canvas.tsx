import { LayoutGrid, LayoutList, Lock, Minus, Network, Plus, Scan } from 'lucide-react'
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react'
import container from './assets/veyra/services/container.svg'
import db from './assets/veyra/services/db.svg'
import gateway from './assets/veyra/services/gateway.svg'
import job from './assets/veyra/services/job.svg'
import { LogsIcon } from './icons'
import type { Edge, Node } from './spec'
import { cx } from './ui'

const W = 266, H = 150
const art = { container, db, gateway, job }
type Point = { x: number; y: number }
type Places = Record<string, Point>

/** Three columns, each centered: entrances and jobs, public services, then what they depend on. */
function arrange(nodes: Node[], narrow: boolean): Places {
  const gap = { x: narrow ? 320 : 399, y: narrow ? 200 : 284 }
  const columns = [0, 1, 2].map((c) => nodes.filter((n) => n.column === c)).filter((c) => c.length)
  const tallest = Math.max(1, ...columns.map((c) => c.length))
  return Object.fromEntries(columns.flatMap((c, i) => c.map((n, row) => [n.id, { x: i * gap.x, y: (row + (tallest - c.length) / 2) * gap.y }])))
}

function wire(a: Point, b: Point) {
  const dx = b.x - a.x, dy = b.y - a.y
  const upright = Math.abs(dx) < W && Math.abs(dy) > H
  const from = upright ? { x: a.x + W / 2, y: a.y + (dy > 0 ? H : 0) } : { x: a.x + (dx > 0 ? W : 0), y: a.y + H / 2 }
  const to = upright ? { x: b.x + W / 2, y: b.y + (dy > 0 ? 0 : H) } : { x: b.x + (dx > 0 ? 0 : W), y: b.y + H / 2 }
  const mid = { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 }
  const bend = upright ? `${from.x} ${mid.y} ${to.x} ${mid.y}` : `${mid.x} ${from.y} ${mid.x} ${to.y}`
  return { from, to, mid, d: `M${from.x} ${from.y} C${bend} ${to.x} ${to.y}` }
}

function stored(key: string): Places {
  try { return JSON.parse(localStorage.getItem(key) ?? '{}') } catch { return {} }
}

const Tool = ({ label, onClick, children }: { label: string; onClick: () => void; children: ReactNode }) => (
  <button type="button" aria-label={label} title={label} onClick={onClick} className="grid h-8 min-w-8 place-items-center rounded-md px-1 text-quiet hover:bg-raise hover:text-ink">{children}</button>
)

/** Services as cards that can be moved, and the lines between them. Positions only change the picture. */
export function Canvas({ id, nodes, edges, selected, onOpen, onLogs, children }: {
  id: string; nodes: Node[]; edges: Edge[]; selected?: string | null; onOpen: (node: string) => void; onLogs?: (node: string) => void; children?: ReactNode
}) {
  const key = `canvas:${id}`
  const box = useRef<HTMLDivElement>(null)
  const drag = useRef<{ pointer: number; node?: string; start: Point; origin: Point; moved: boolean } | null>(null)
  const [camera, setCamera] = useState({ x: 0, y: 0, z: 1 })
  const [moved, setMoved] = useState<Places>(() => stored(key))
  const [narrow, setNarrow] = useState(false)
  // Steps glide; what follows the hand or the wheel does not.
  const [glide, setGlide] = useState(false)
  const step = (act: () => void) => () => { setGlide(true); act() }
  const [list, setList] = useState(() => matchMedia('(max-width: 640px)').matches)
  const places = useMemo(() => {
    const base = arrange(nodes, narrow)
    return Object.fromEntries(nodes.map((n) => [n.id, moved[n.id] ?? base[n.id]])) as Places
  }, [nodes, moved, narrow])

  const fit = () => {
    const b = box.current, at = Object.values(places)
    if (!b || !at.length) return
    const left = Math.min(...at.map((p) => p.x)), top = Math.min(...at.map((p) => p.y))
    const width = Math.max(...at.map((p) => p.x)) - left + W, height = Math.max(...at.map((p) => p.y)) - top + H
    const z = Math.max(0.25, Math.min(1.1, (b.clientWidth - 64) / width, (b.clientHeight - 150) / height))
    setCamera({ z, x: (b.clientWidth - width * z) / 2 - left * z, y: (b.clientHeight - height * z) / 2 - top * z })
  }
  const zoom = (by: number, at?: Point) => setCamera((c) => {
    const p = at ?? { x: (box.current?.clientWidth ?? 0) / 2, y: (box.current?.clientHeight ?? 0) / 2 }
    const z = Math.max(0.25, Math.min(2, c.z * by))
    return { z, x: p.x - ((p.x - c.x) * z) / c.z, y: p.y - ((p.y - c.y) * z) / c.z }
  })

  // Fits again when the set of cards or the space changes, not while someone moves a card.
  const shape = nodes.map((n) => n.id).join()
  const refit = useRef(fit)
  refit.current = fit
  useLayoutEffect(() => { refit.current() }, [shape, narrow, list])
  useEffect(() => {
    const b = box.current
    if (!b) return
    const watch = new ResizeObserver(() => { setNarrow(b.clientWidth < 680); refit.current() })
    // React's own wheel listener is passive and could not keep the page from scrolling.
    const wheel = (e: WheelEvent) => { e.preventDefault(); setGlide(false); const r = b.getBoundingClientRect(); zoom(Math.exp(-e.deltaY * 0.0015), { x: e.clientX - r.left, y: e.clientY - r.top }) }
    watch.observe(b)
    b.addEventListener('wheel', wheel, { passive: false })
    return () => { watch.disconnect(); b.removeEventListener('wheel', wheel) }
  }, [list])

  const down = (e: PointerEvent) => {
    if (drag.current || e.button !== 0 || (e.target as Element).closest('[data-tools]')) return
    setGlide(false)
    const node = (e.target as Element).closest<HTMLElement>('[data-node]')?.dataset.node
    drag.current = { pointer: e.pointerId, node, start: { x: e.clientX, y: e.clientY }, origin: node ? places[node] : camera, moved: false }
    e.currentTarget.setPointerCapture(e.pointerId)
  }
  const move = (e: PointerEvent) => {
    const d = drag.current
    if (!d || d.pointer !== e.pointerId) return
    const dx = e.clientX - d.start.x, dy = e.clientY - d.start.y
    if (!d.moved && Math.hypot(dx, dy) < 4) return
    d.moved = true
    if (d.node) setMoved((m) => ({ ...m, [d.node!]: { x: d.origin.x + dx / camera.z, y: d.origin.y + dy / camera.z } }))
    else setCamera((c) => ({ ...c, x: d.origin.x + dx, y: d.origin.y + dy }))
  }
  const up = (e: PointerEvent) => {
    const d = drag.current
    if (!d || d.pointer !== e.pointerId) return
    drag.current = null
    if (d.node && d.moved) localStorage.setItem(key, JSON.stringify(moved))
    else if (d.node && e.type === 'pointerup') onOpen(d.node)
  }
  const keys = (e: KeyboardEvent) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return
    if (e.key.toLowerCase() === 'f') step(fit)()
    else if (e.key === '+' || e.key === '=') step(() => zoom(1.15))()
    else if (e.key === '-') step(() => zoom(1 / 1.15))()
  }
  const reset = () => { localStorage.removeItem(key); setMoved({}); requestAnimationFrame(() => refit.current()) }

  const dead = new Set(nodes.filter((n) => n.state === 'down').map((n) => n.id))

  const logs = (n: Node, className: string, at?: CSSProperties) => onLogs && n.kind !== 'gateway' && (
    <button data-tools type="button" aria-label={`Logs of ${n.name}`} title="Logs" onClick={() => onLogs(n.id)} style={at} className={cx('grid size-8 place-items-center rounded-lg text-quiet transition-colors hover:bg-raise hover:text-ink', className)}><LogsIcon size={16} /></button>
  )
  const views = (
    <div data-tools role="group" aria-label="View" className="absolute top-4 right-4 z-10 flex gap-0.5 rounded-lg border border-line bg-panel p-0.5">
      {([[false, 'Canvas', Network], [true, 'List', LayoutList]] as const).map(([v, label, Icon]) => (
        <button key={label} type="button" aria-pressed={list === v} onClick={() => setList(v)} className={cx('flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium', list === v ? 'bg-raise text-ink' : 'text-quiet hover:text-ink')}><Icon size={14} />{label}</button>))}
    </div>
  )
  if (list) return (
    <div className="relative h-full overflow-auto p-4 pt-16">{children}{views}
      <ul className="panel divide-y divide-line">{nodes.map((n) => (
        <li key={n.id} className="flex items-center"><button type="button" onClick={() => onOpen(n.id)} className="flex min-w-0 flex-1 items-center gap-3 px-4 py-3 text-left hover:bg-raise/60">
          <img src={art[n.kind]} alt="" width={34} height={34} /><span className="min-w-0 flex-1"><span className="block truncate font-medium">{n.name}</span><span className="block truncate text-quiet">{n.type} · {n.foot}</span></span>
          <span className="shrink-0 text-xs text-quiet">{n.note}</span></button>{logs(n, 'mr-3 shrink-0')}</li>))}</ul>
    </div>
  )
  return (
    <div ref={box} className={cx('appear canvas relative h-full cursor-grab overflow-hidden select-none active:cursor-grabbing', glide && 'transition-[background-position,background-size] duration-300')} onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up} onKeyDown={keys}
      style={{ backgroundPosition: `${camera.x}px ${camera.y}px`, backgroundSize: `${20 * camera.z}px ${20 * camera.z}px` }}>
      <div className={cx('absolute origin-top-left', glide && 'transition-transform duration-300')} style={{ transform: `translate(${camera.x}px,${camera.y}px) scale(${camera.z})` }}>
        <svg aria-hidden className="pointer-events-none absolute overflow-visible" width={1} height={1}>
          {edges.map((e) => {
            if (!places[e.from] || !places[e.to]) return null
            const w = wire(places[e.from], places[e.to]), wide = e.label.length * 7 + 18, broken = dead.has(e.from) || dead.has(e.to)
            const color = broken ? 'var(--veyra-failed)' : e.dashed ? 'var(--veyra-warning)' : 'var(--veyra-edge)'
            return (
              <g key={`${e.from}>${e.to}`}>
                {/* A broken connection comes apart in the middle, and joins again. */}
                <path d={w.d} pathLength={e.dashed ? undefined : 100} fill="none" strokeWidth={2} className="line" style={{ stroke: color, strokeDasharray: e.dashed ? '6 5' : broken ? '31 38 31 0' : '50 0 50 0' }} />
                {broken && !e.dashed && !dead.has(e.from) && <path d={w.d} pathLength={100} fill="none" strokeWidth={4} strokeLinecap="round" stroke={color} className="tried" />}
                {!e.still && !broken && <path d={w.d} pathLength={100} fill="none" strokeWidth={4} strokeLinecap="round" stroke={e.dashed ? 'var(--veyra-warning)' : 'var(--veyra-primary)'} className="flow" />}
                {[w.from, w.to].map((p, i) => <circle key={i} cx={p.x} cy={p.y} r={4.5} fill={color} className="line" stroke="var(--veyra-card)" strokeWidth={2} />)}
                <rect x={w.mid.x - wide / 2} y={w.mid.y - 11} width={wide} height={22} rx={6} fill="var(--veyra-surface)" stroke={broken ? color : 'var(--veyra-outline)'} className="line" />
                <text x={w.mid.x} y={w.mid.y + 4} textAnchor="middle" fontSize={11.5} fill={broken ? color : 'var(--veyra-muted)'} className="line font-mono">{e.label}</text>
              </g>)
          })}
        </svg>
        {nodes.map((n) => (
          <button key={n.id} type="button" data-node={n.id} aria-label={`${n.name}, ${n.type}, ${n.foot}`}
            // Pointer clicks are told apart from drags above; this one is the keyboard's.
            onClick={(e) => { if (e.detail === 0) onOpen(n.id) }} style={{ left: places[n.id].x, top: places[n.id].y, width: W, height: H }}
            className={cx('absolute flex cursor-grab flex-col rounded-[14px] border bg-card text-left shadow-lg shadow-black/10 transition hover:border-accent', n.state === 'down' && 'down', n.state === 'off' && 'opacity-60 grayscale', n.state === 'down' ? 'border-bad' : selected === n.id ? 'border-accent ring-3 ring-accent/25' : n.hub ? 'border-edge ring-3 ring-accent/10' : 'border-outline')}>
            <span className={cx('flex items-center gap-3 px-4 pt-4', onLogs && n.kind !== 'gateway' && 'pr-12')}><img src={art[n.kind]} alt="" draggable={false} width={39} height={39} />
              <span className="min-w-0"><span className="block truncate font-semibold">{n.name}</span><span className="block truncate text-xs text-quiet">{n.type}</span></span></span>
            <span className="flex flex-1 items-center truncate px-4 font-mono text-xs text-quiet"><span className="truncate">{n.meta}</span></span>
            <span className="flex h-10 items-center justify-between border-t border-line px-4 text-xs"><span className={cx('flex items-center gap-1.5 font-medium', n.state === 'down' && 'text-bad')}>{n.state === 'down' && <i className="ember size-1.5 rounded-full bg-current" />}{n.foot}</span><span className="flex items-center gap-1 text-quiet">{n.kind === 'gateway' && <Lock size={12} />}{n.note}</span></span>
          </button>))}
        {/* Beside the card, not in it: a button cannot hold another. */}
        {nodes.map((n) => <Fragment key={n.id}>{logs(n, 'absolute', { left: places[n.id].x + W - 44, top: places[n.id].y + 14 })}</Fragment>)}
      </div>
      {children}{views}
      <div data-tools className="absolute bottom-4 left-4 z-10 flex items-center gap-0.5 rounded-lg border border-line bg-panel p-0.5 shadow-lg shadow-black/10">
        <Tool label="Zoom out" onClick={step(() => zoom(1 / 1.15))}><Minus size={15} /></Tool>
        <Tool label="Actual size" onClick={step(() => zoom(1 / camera.z))}><span className="w-10 font-mono text-xs">{Math.round(camera.z * 100)}%</span></Tool>
        <Tool label="Zoom in" onClick={step(() => zoom(1.15))}><Plus size={15} /></Tool>
        <Tool label="Fit to view (F)" onClick={step(fit)}><Scan size={15} /></Tool>
        <Tool label="Reset positions" onClick={reset}><LayoutGrid size={15} /></Tool>
      </div>
      <div className="pointer-events-none absolute right-4 bottom-5 hidden gap-4 text-xs text-quiet sm:flex"><span className="flex items-center gap-2"><i className="w-5 border-t-2 border-edge" />Service connection</span>{edges.some((e) => dead.has(e.from) || dead.has(e.to)) && <span className="appear flex items-center gap-2 text-bad"><i className="flex w-5 justify-between *:w-1.5 *:border-t-2 *:border-bad"><b /><b /></i>Broken</span>}<span className="flex items-center gap-2"><i className="w-5 border-t-2 border-dashed border-warn" />Lifecycle job</span></div>
    </div>
  )
}
