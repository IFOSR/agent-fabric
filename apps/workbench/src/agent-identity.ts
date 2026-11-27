import { createContext, useContext, type CSSProperties } from 'react';

export const agentColors = {
  blue: { name: '蓝色', ink: '#315da5' },
  violet: { name: '紫色', ink: '#774b9a' },
  teal: { name: '青绿色', ink: '#076c65' },
  ochre: { name: '赭黄色', ink: '#90551a' },
  berry: { name: '莓红色', ink: '#963d61' },
  olive: { name: '橄榄绿', ink: '#52661f' },
  slate: { name: '深灰蓝', ink: '#414b60' },
  green: { name: '松绿色', ink: '#24633e' },
  clay: { name: '陶棕色', ink: '#874c35' },
  steel: { name: '钢蓝色', ink: '#3d6088' },
  cyan: { name: '灰青色', ink: '#3e5f69' },
} as const;

type AgentColor = keyof typeof agentColors;
export type AgentDisplayColors = Readonly<Record<string, string>>;
export const AgentColorsContext = createContext<AgentDisplayColors>({});

// Keep the defaults stable across views and independent of execution order.
const defaultPalette: AgentColor[] = ['cyan', 'violet', 'green', 'berry', 'teal', 'clay', 'slate', 'olive', 'steel', 'ochre'];

type AgentIdentityStyle = CSSProperties & { '--agent-ink': string };

function defaultAgentColor(role: string): AgentColor {
  if (role === 'main') return 'blue';
  let hash = 2166136261;
  for (let index = 0; index < role.length; index++) {
    hash = Math.imul(hash ^ role.charCodeAt(index), 16777619);
  }
  return defaultPalette[(hash >>> 10) % defaultPalette.length];
}

export function agentColorPreset(role: string, override?: string | null) {
  const color = override && Object.hasOwn(agentColors, override) ? override as AgentColor : defaultAgentColor(role);
  return agentColors[color];
}

export function agentIdentityStyle(role: string | null | undefined, override?: string | null): AgentIdentityStyle | undefined {
  if (!role || role === 'user' || role === 'unknown') return undefined;
  return { '--agent-ink': agentColorPreset(role, override).ink };
}

export function useAgentIdentity() {
  const colors = useContext(AgentColorsContext);
  return (role: string | null | undefined) => agentIdentityStyle(role, role ? colors[role] : undefined);
}
