import React from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import './styles.css';

/**
 * A render error must never leave the workbench as an empty page. Keep the
 * message visible and offer a reload so the user can continue from the last
 * persisted state.
 */
class ErrorBoundary extends React.Component<{ children: React.ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  componentDidCatch(error: Error, info: React.ErrorInfo) {
    console.error('workbench render failed', error, info.componentStack);
  }
  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div style={{ padding: 32, fontFamily: 'system-ui, sans-serif', color: '#1f2328' }}>
        <h2 style={{ margin: '0 0 8px', fontSize: 18 }}>页面渲染失败</h2>
        <p style={{ margin: '0 0 16px', color: '#5b6167' }}>
          数据已保存在服务端，刷新后可以从最近状态继续。
        </p>
        <pre style={{ margin: '0 0 16px', padding: 12, background: '#f5f6f8', borderRadius: 8, fontSize: 12, whiteSpace: 'pre-wrap' }}>
          {this.state.error.message}
        </pre>
        <button type="button" onClick={() => window.location.reload()}>重新加载</button>
      </div>
    );
  }
}

createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>,
);
