-- Steps of a plan the agent is carrying out: status, times and why one failed. Secret values are
-- taken out by the agent.
alter table agent_operations add column progress jsonb;
