import type { ReactNode } from 'react';
import { useAgentIdentity } from './agent-identity';

export function AgentLabel({ role, children, className = '' }: {
  role?: string | null;
  children: ReactNode;
  className?: string;
}) {
  const style = useAgentIdentity()(role);
  return <span className={style ? `${className} agent-identity`.trim() : className} style={style}>{children}</span>;
}
