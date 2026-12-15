import React from 'react';
import {AlertTriangle, ArrowLeft, RefreshCw, ShieldCheck, ShieldAlert, Wifi, WifiOff} from 'lucide-react';
import {getAudit, startAudit, subscribeAudit} from '@/lib/api';
import {useUIStore} from '@/store';
import type {AuditFinding, AuditReport, AuditWsEvent} from '@/types';

interface HealthViewProps {
    onBack: () => void;
}

type SectionKey = 'breached' | 'reused' | 'weak' | 'stale' | 'no2fa';

type BreachState =
    | {phase: 'idle'}
    | {phase: 'running'; done: number; total: number; findings: AuditFinding[]}
    | {phase: 'done'; findings: AuditFinding[]}
    | {phase: 'error'; message: string};

const SECTIONS: Array<{key: SectionKey; label: string; hint: string}> = [
    {key: 'breached', label: '已泄露', hint: '密码出现在公开泄露库中，请立即更换'},
    {key: 'reused', label: '重复使用', hint: '同一密码用于多个站点，一处泄露即全部失守'},
    {key: 'weak', label: '弱密码', hint: '长度不足或字符类单一'},
    {key: 'stale', label: '长期未换', hint: '超过一年未修改'},
    {key: 'no2fa', label: '高价值站点无 2FA', hint: '建议为这些站点开启两步验证'},
];

export const HealthView: React.FC<HealthViewProps> = ({onBack}) => {
    const showDetailView = useUIStore((s) => s.showDetailView);
    const [offline, setOffline] = React.useState(false);
    const [report, setReport] = React.useState<AuditReport | null>(null);
    const [breach, setBreach] = React.useState<BreachState>({phase: 'idle'});
    const [loading, setLoading] = React.useState(true);
    const [error, setError] = React.useState<string | null>(null);
    const [open, setOpen] = React.useState<Record<SectionKey, boolean>>({
        breached: true, reused: true, weak: false, stale: false, no2fa: false,
    });
    const closeSocket = React.useRef<(() => void) | null>(null);

    const run = React.useCallback(async (skipNetwork: boolean) => {
        // Tear down any live stream before starting a new one.
        closeSocket.current?.();
        closeSocket.current = null;
        setLoading(true);
        setError(null);
        setBreach({phase: 'idle'});
        try {
            if (skipNetwork) {
                // Fully offline: one request, complete report, nothing to stream.
                const full = await getAudit({offline: true});
                setReport(full);
                setBreach({phase: 'done', findings: []});
                return;
            }
            // Online: the offline half arrives immediately; breach findings stream in.
            const start = await startAudit({});
            setReport(start.offline);
            setBreach({phase: 'running', done: 0, total: 0, findings: []});
            closeSocket.current = subscribeAudit(start.wsTicket,
                (event) => handleEvent(event),
                () => setBreach((b) => b.phase === 'running' ? {phase: 'error', message: '连接中断'} : b),
            );
        } catch (e: any) {
            setError(e?.message || '扫描失败');
        } finally {
            setLoading(false);
        }
    }, []);

    const handleEvent = (event: AuditWsEvent) => {
        switch (event.type) {
            case 'audit.started':
                return;
            case 'progress':
                setBreach((b) => b.phase === 'running' ? {...b, done: event.done, total: event.total} : b);
                return;
            case 'finding':
                setBreach((b) => b.phase === 'running'
                    ? {...b, findings: [...b.findings, event as AuditFinding]}
                    : b);
                return;
            case 'audit.done':
                // The server's final report is authoritative; prefer it over the accumulated list.
                setBreach({phase: 'done', findings: event.report.breached});
                setReport((r) => r ? {...r, ...event.report} : event.report);
                return;
            case 'audit.error':
                setBreach({phase: 'error', message: event.message});
                return;
        }
    };

    React.useEffect(() => {
        run(offline);
        return () => { closeSocket.current?.(); };
    }, [run, offline]);

    const countOf = (key: SectionKey): number => {
        if (!report) return 0;
        if (key === 'breached') {
            return breach.phase === 'done' || breach.phase === 'running' ? breach.findings.length : 0;
        }
        if (key === 'reused') return report.reused.reduce((n, g) => n + g.count, 0);
        return report[key].length;
    };

    const toggle = (key: SectionKey) => setOpen((p) => ({...p, [key]: !p[key]}));
    const breachRunning = breach.phase === 'running';
    const total = report ? countOf('breached') + countOf('reused') + countOf('weak') + countOf('stale') + countOf('no2fa') : 0;

    return (
        <div className="flex flex-col h-screen bg-gray-50">
            <header className="flex items-center gap-3 px-4 py-3 bg-white border-b border-gray-200">
                <button onClick={onBack} className="p-2 hover:bg-gray-100 rounded-lg transition-colors">
                    <ArrowLeft className="w-5 h-5 text-gray-600"/>
                </button>
                <h1 className="text-lg font-semibold text-gray-800">密码健康</h1>
                <div className="ml-auto flex items-center gap-2">
                    <button
                        onClick={() => setOffline((v) => !v)}
                        title={offline ? '当前离线：未查询泄露库' : '当前联网：已查询泄露库'}
                        className={`flex items-center gap-1 text-xs px-2 py-1 rounded-md border ${offline ? 'bg-gray-100 text-gray-500 border-gray-200' : 'bg-green-50 text-green-700 border-green-200'}`}>
                        {offline ? <WifiOff className="w-3.5 h-3.5"/> : <Wifi className="w-3.5 h-3.5"/>}
                        {offline ? '离线' : '联网'}
                    </button>
                    <button
                        onClick={() => run(offline)}
                        disabled={loading}
                        className="p-2 hover:bg-gray-100 rounded-lg transition-colors disabled:opacity-50"
                        title="重新扫描">
                        <RefreshCw className={`w-5 h-5 text-gray-600 ${loading || breachRunning ? 'animate-spin' : ''}`}/>
                    </button>
                </div>
            </header>

            <div className="flex-1 overflow-y-auto">
                {loading && !report && (
                    <div className="px-4 py-10 text-center text-sm text-gray-500">正在扫描…</div>
                )}
                {error && (
                    <div className="mx-4 mt-4 p-3 rounded-lg bg-red-50 border border-red-200 text-sm text-red-700">{error}</div>
                )}
                {report && !error && (
                    <>
                        {/* Summary */}
                        <div className="px-4 pt-4 pb-2 flex items-center gap-3">
                            {total === 0 && !breachRunning ? (
                                <ShieldCheck className="w-8 h-8 text-green-600"/>
                            ) : (
                                <ShieldAlert className="w-8 h-8 text-amber-600"/>
                            )}
                            <div>
                                <div className="text-sm font-medium text-gray-800">
                                    {breachRunning ? `泄露查询中 ${breach.phase === 'running' && breach.total ? `${breach.done}/${breach.total}` : ''}`
                                        : total === 0 ? '未发现问题' : `发现 ${total} 个问题`}
                                </div>
                                <div className="text-xs text-gray-500">
                                    {`扫描 ${report.scanned} 条登录 · 泄露查询${offline ? '关闭' : '已开启'}`}
                                </div>
                            </div>
                        </div>

                        {breach.phase === 'running' && breach.total > 0 && (
                            <div className="mx-4 mb-3 h-1.5 rounded-full bg-gray-200 overflow-hidden">
                                <div className="h-full bg-red-500 transition-all" style={{width: `${Math.round((breach.done / breach.total) * 100)}%`}}/>
                            </div>
                        )}
                        {breach.phase === 'error' && (
                            <div className="mx-4 mb-3 px-3 py-2 rounded-lg bg-amber-50 border border-amber-200 text-xs text-amber-800">
                                {`泄露查询未完成：${breach.message}。其余检查结果不受影响。`}
                            </div>
                        )}

                        {SECTIONS.map(({key, label, hint}) => {
                            const n = countOf(key);
                            const expanded = open[key];
                            const rows: AuditFinding[] = key === 'breached'
                                ? (breach.phase === 'done' || breach.phase === 'running' ? breach.findings : [])
                                : key === 'reused' ? [] : report[key];
                            return (
                                <div key={key} className="mb-3">
                                    <button
                                        onClick={() => toggle(key)}
                                        className="w-full flex items-center gap-3 px-4 py-3 bg-white border-y border-gray-200 hover:bg-gray-50 transition-colors">
                                        <span className={`w-2.5 h-2.5 rounded-full ${n === 0 ? 'bg-gray-300' : key === 'breached' ? 'bg-red-500' : key === 'reused' ? 'bg-orange-500' : 'bg-amber-400'}`}/>
                                        <span className="text-sm font-medium text-gray-800 flex-1 text-left">{label}</span>
                                        {key === 'breached' && breachRunning && (
                                            <span className="text-xs text-gray-400">查询中…</span>
                                        )}
                                        <span className={`text-sm tabular-nums ${n === 0 ? 'text-gray-400' : 'text-gray-700'}`}>{n}</span>
                                    </button>
                                    {expanded && n > 0 && (
                                        <div className="bg-white border-b border-gray-200">
                                            <div className="px-4 py-2 text-xs text-gray-500">{hint}</div>
                                            {key === 'reused'
                                                ? report.reused.map((g, i) => <ReuseGroupRow key={i} group={g} onOpen={showDetailView}/>)
                                                : rows.map((f) => <FindingRow key={f.itemId + f.kind} finding={f} onOpen={showDetailView}/>)}
                                        </div>
                                    )}
                                </div>
                            );
                        })}
                    </>
                )}
            </div>
        </div>
    );
};

const FindingRow: React.FC<{finding: AuditFinding; onOpen: (id: string, type: 'login' | 'note' | 'card') => void}> = ({finding, onOpen}) => (
    <button
        onClick={() => onOpen(finding.itemId, 'login')}
        className="w-full flex items-center gap-3 px-4 py-2.5 hover:bg-gray-50 transition-colors border-t border-gray-100 text-left">
        <AlertTriangle className="w-4 h-4 text-amber-500 shrink-0"/>
        <div className="flex-1 min-w-0">
            <div className="text-sm text-gray-800 truncate">{finding.itemName}</div>
            <div className="text-xs text-gray-500 truncate">{finding.site !== '-' ? `${finding.site} · ` : ''}{finding.detail}</div>
        </div>
    </button>
);

const ReuseGroupRow: React.FC<{group: import('@/types').AuditReuseGroup; onOpen: (id: string, type: 'login' | 'note' | 'card') => void}> = ({group, onOpen}) => (
    <div className="border-t border-gray-100">
        <div className="px-4 py-2 text-xs text-gray-500">同一密码 × {group.count}</div>
        {group.members.map((m) => (
            <button
                key={m.itemId}
                onClick={() => onOpen(m.itemId, 'login')}
                className="w-full flex items-center gap-3 px-6 py-2 hover:bg-gray-50 transition-colors text-left">
                <span className="text-sm text-gray-800 truncate flex-1">{m.itemName}</span>
                <span className="text-xs text-gray-500 truncate">{m.site}</span>
            </button>
        ))}
    </div>
);
