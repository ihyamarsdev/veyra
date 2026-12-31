import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { BrowserRouter, Link, Route, Routes } from 'react-router'
import { Toaster } from 'sonner'
import { ApiError } from './api'
import './index.css'
import { Access } from './pages/access'
import { Agents } from './pages/agents'
import { LetAgentIn } from './pages/agent-request'
import { ApplicationPage } from './pages/application'
import { BlueprintPage, Blueprints } from './pages/blueprints'
import { ClusterPage, Clusters } from './pages/clusters'
import { Devices } from './pages/device'
import { EnvironmentPage } from './pages/environment'
import { Environments } from './pages/environments'
import { Audit, Settings } from './pages/organization'
import { Overview } from './pages/overview'
import { ProjectPage, Projects } from './pages/projects'
import { Security } from './pages/security'
import { Welcome } from './pages/signin'
import { Shell } from './shell'
import { Empty } from './ui'

const client = new QueryClient({
  defaultOptions: { queries: { staleTime: 4000, retry: (n, e) => n < 2 && !(e instanceof ApiError && e.status < 500) } },
})

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <QueryClientProvider client={client}>
      <BrowserRouter>
        <Routes>
          <Route path="welcome" element={<Welcome />} />
          <Route element={<Shell />}>
            <Route index element={<Overview />} />
            <Route path="environments" element={<Environments />} />
            <Route path="environments/:id" element={<EnvironmentPage />} />
            <Route path="blueprints" element={<Blueprints />} />
            <Route path="blueprints/:id" element={<BlueprintPage />} />
            <Route path="projects" element={<Projects />} />
            <Route path="projects/:id" element={<ProjectPage />} />
            <Route path="applications/:id" element={<ApplicationPage />} />
            <Route path="clusters" element={<Clusters />} />
            <Route path="clusters/:id" element={<ClusterPage />} />
            <Route path="agents" element={<Agents />} />
            <Route path="oauth/authorize" element={<LetAgentIn />} />
            <Route path="access" element={<Access />} />
            <Route path="device" element={<Devices />} />
            <Route path="security" element={<Security />} />
            <Route path="audit" element={<Audit />} />
            <Route path="settings" element={<Settings />} />
            <Route path="*" element={<Empty art="restricted" title="This page does not exist" action={<Link to="/" className="link">Go to the overview</Link>} />} />
          </Route>
        </Routes>
      </BrowserRouter>
      <Toaster position="bottom-left" offset={{ left: 80, bottom: 72 }} toastOptions={{ style: { background: 'var(--veyra-surface)', color: 'var(--veyra-text)', borderColor: 'var(--veyra-border)', fontFamily: 'inherit' } }} />
    </QueryClientProvider>
  </StrictMode>,
)
