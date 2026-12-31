import { Check, Eye, EyeOff, KeyRound, Loader2 } from 'lucide-react'
import { useEffect, useId, useState, type FormEvent, type InputHTMLAttributes, type ReactNode } from 'react'
import { useMutation } from '@tanstack/react-query'
import { useLocation } from 'react-router'
import { call, useGet, type ApiError } from '../api'
import grid from '../assets/veyra/illustrations/grid-background.svg'
import { Logo, Problem, Skeleton, buttonClass, cx } from '../ui'

/** The product in one picture: branches with time left, each burning down at its own pace. */
const branches: [string, number][] = [['feature/checkout', 34], ['fix/cart-total', 21], ['feature/dark-mode', 40], ['pr-218', 9], ['release/2.4', 29], ['feature/search', 15]]
function Fuses() {
  return (
    <div aria-hidden className="space-y-6">
      {branches.map(([name, lit], row) => (
        <div key={name}>
          <p className="mb-2 font-mono text-xs text-white/55">{name}</p>
          <div className="flex gap-1">{Array.from({ length: 40 }, (_, i) => (
            <span key={i} style={i < lit ? { animationDelay: `${(lit - i) * (1.6 + (row % 3) * 0.7)}s` } : undefined} className={cx('h-5 flex-1 rounded-[3px]', i < lit ? 'burn bg-[#7864ff]' : 'bg-[#7864ff]/15')} />
          ))}</div>
        </div>
      ))}
    </div>
  )
}

function Frame({ title, text, children }: { title: string; text?: ReactNode; children: ReactNode }) {
  return (
    <div className="grid min-h-screen lg:grid-cols-[1.1fr_1fr]">
      <section style={{ backgroundImage: `url("${grid}")` }} className="hidden flex-col justify-between bg-[#151526] p-12 text-[#f5f5fa] lg:flex xl:p-16">
        <Logo onDark />
        <p className="my-12 max-w-lg text-4xl leading-[1.15] font-semibold tracking-tight text-balance">Every branch gets its own place to run, until its time is up.</p>
        <Fuses />
      </section>
      <main className="flex flex-col justify-center px-6 py-12 sm:px-12">
        <div className="mx-auto w-full max-w-sm">
          <Logo className="mb-8 lg:hidden" />
          <h1 className="!text-2xl">{title}</h1>
          {text && <p className="mt-2 text-quiet">{text}</p>}
          <div className="mt-8">{children}</div>
        </div>
      </main>
    </div>
  )
}

function Field({ label, onText, end, hint, ...p }: { label: string; onText: (v: string) => void; end?: ReactNode; hint?: ReactNode } & InputHTMLAttributes<HTMLInputElement>) {
  const id = useId()
  return (
    <div className="space-y-1.5">
      <label htmlFor={id} className="block font-medium">{label}</label>
      <div className="relative"><input id={id} required aria-describedby={hint ? `${id}-hint` : undefined} className={cx('input !h-11 !text-base', !!end && 'pr-11')} onChange={(e) => onText(e.target.value)} {...p} />{end}</div>
      {hint && <div id={`${id}-hint`} className="text-[13px] text-quiet">{hint}</div>}
    </div>
  )
}

const MIN = 12
export function Password({ label = 'Password', value, onText, fresh, ...p }: { label?: string; value: string; onText: (v: string) => void; fresh?: boolean; autoFocus?: boolean }) {
  const [shown, show] = useState(false)
  const long = [...value].length >= MIN
  return (
    <Field label={label} type={shown ? 'text' : 'password'} value={value} onText={onText} minLength={fresh ? MIN : undefined} autoComplete={fresh ? 'new-password' : 'current-password'} {...p}
      hint={fresh && <span className={cx('flex items-center gap-1.5', long && 'text-ok')}>{long && <Check size={14} />}At least {MIN} characters. A few random words work well.</span>}
      end={<button type="button" aria-label={shown ? 'Hide password' : 'Show password'} onClick={() => show(!shown)} className="absolute top-0 right-0 grid size-11 place-items-center rounded-lg text-quiet hover:text-ink">{shown ? <EyeOff size={17} /> : <Eye size={17} />}</button>} />
  )
}

/** Sends credentials, then loads the app from scratch with the new session. */
function useEnter(path: string, needsCode?: () => void) {
  const enter = useMutation<'' | { needs_code: boolean }, ApiError, object>({ mutationFn: (body) => call('POST', path, body), // Signing in on a page that asked for it leads back to that page.
    onSuccess: (r) => r && needsCode ? needsCode() : location.assign(location.pathname === '/welcome' ? '/' : location.pathname + location.search) })
  const submit = (body: object) => (e: FormEvent) => { e.preventDefault(); enter.mutate(body) }
  // Stays busy while the page is being replaced.
  return { submit, busy: enter.isPending || (enter.isSuccess && !(enter.data && needsCode)), error: enter.error }
}

const Submit = ({ busy, children }: { busy: boolean; children: ReactNode }) => <button type="submit" disabled={busy} className={cx(buttonClass('main'), '!h-11 w-full text-base')}>{busy && <Loader2 size={17} className="animate-spin" />}{children}</button>

function PasswordLogin() {
  const [email, setEmail] = useState(''), [password, setPassword] = useState('')
  const [code, setCode] = useState<string | null>(null)
  const { submit, busy, error } = useEnter('/auth/password', () => setCode(''))
  if (code !== null) return (
    <form className="space-y-5" onSubmit={submit({ email, password, code })}>
      <Field label="Code from your authenticator app" autoComplete="one-time-code" autoFocus value={code} onText={setCode} hint="Lost your phone? Type a recovery code instead. Without those, an administrator can turn two-step sign-in off for you." />
      <Problem error={error} />
      <Submit busy={busy}>Sign in</Submit>
      <button type="button" className="link" onClick={() => setCode(null)}>Back</button>
    </form>)
  return (
    <form className="space-y-5" onSubmit={submit({ email, password })}>
      <Field label="Email" type="email" autoComplete="username" autoFocus value={email} onText={setEmail} />
      <Password value={password} onText={setPassword} />
      <Problem error={error} />
      <Submit busy={busy}>Sign in</Submit>
      <p className="text-[13px] text-quiet">Forgot your password? An administrator of your organization can give you a link to set a new one.</p>
    </form>
  )
}

function FirstAccount() {
  const [name, setName] = useState(''), [email, setEmail] = useState(''), [password, setPassword] = useState('')
  // The link in the log carries it, after the # so that it stays out of access logs.
  const [code, setCode] = useState(() => location.hash.replace(/^#setup=/, '').replace('#', ''))
  const { submit, busy, error } = useEnter('/auth/setup')
  return (
    <form className="space-y-5" onSubmit={submit({ code, name, email, password })}>
      <Field label="Setup code" autoComplete="off" value={code} onText={setCode} hint="In the server's log, so that nobody else can take over a new installation." />
      <Field label="Your name" autoComplete="name" autoFocus value={name} onText={setName} />
      <Field label="Email" type="email" autoComplete="username" value={email} onText={setEmail} />
      <Password fresh value={password} onText={setPassword} />
      <Problem error={error} />
      <Submit busy={busy}>Create account</Submit>
    </form>
  )
}

export function SignIn() {
  const methods = useGet<{ password: boolean; sso: boolean; setup: boolean }>('/auth/methods')
  const m = methods.data
  if (!m) return <Frame title="Sign in">{methods.error ? <Problem error={methods.error} /> : <Skeleton rows={2} />}</Frame>
  const sso = m.sso && <a href="/api/v1/auth/login" onClick={() => sessionStorage.setItem('after-sign-in', location.pathname + location.search)} className={cx(buttonClass(m.password ? 'plain' : 'main'), '!h-11 w-full text-base')}><KeyRound size={17} />Continue with single sign-on</a>
  if (m.setup) return <Frame title="Create the first account" text="Nobody uses this platform yet. You will be able to invite everyone else.">{sso && <div className="mb-6">{sso}</div>}<FirstAccount /></Frame>
  return (
    <Frame title="Sign in">
      {m.password && <PasswordLogin />}
      {m.password && sso && <div className="my-6 flex items-center gap-4 text-[13px] text-quiet"><span className="h-px flex-1 bg-line" />or<span className="h-px flex-1 bg-line" /></div>}
      {sso}
    </Frame>
  )
}

/** Where an invitation or new-password link leads. */
export function Welcome() {
  const token = useLocation().hash.slice(1)
  const owner = useMutation<{ email: string; name: string }, ApiError>({ mutationFn: () => call('POST', '/auth/link/check', { token }) })
  const [name, setName] = useState(''), [password, setPassword] = useState('')
  const { submit, busy, error } = useEnter('/auth/link')
  const { mutate: check } = owner
  useEffect(() => check(), [check, token])
  if (owner.error) return <Frame title="This link does not work"><div className="space-y-5"><Problem error={owner.error} /><a href="/" className="link">Go to sign in</a></div></Frame>
  if (!owner.data) return <Frame title="Welcome"><Skeleton rows={2} /></Frame>
  return (
    <Frame title={owner.data.name ? `Welcome back, ${owner.data.name}` : 'Welcome'} text={<>Choose a password for <span className="font-medium text-ink">{owner.data.email}</span>.</>}>
      <form className="space-y-5" onSubmit={submit({ token, name, password })}>
        {/* Lets password managers save the right account. */}
        <input type="email" autoComplete="username" value={owner.data.email} readOnly hidden />
        {!owner.data.name && <Field label="Your name" autoComplete="name" autoFocus value={name} onText={setName} />}
        <Password fresh value={password} onText={setPassword} />
        <Problem error={error} />
        <Submit busy={busy}>Save and sign in</Submit>
      </form>
    </Frame>
  )
}
