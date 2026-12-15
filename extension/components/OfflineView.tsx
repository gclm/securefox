import React, {useState} from 'react';
import {AlertTriangle, RefreshCw, Terminal} from 'lucide-react';

interface OfflineViewProps {
    /** Reason reported by the last failed probe, for the details line. */
    detail?: string;
    /** Re-run the status probe. Resolves true when the service answered. */
    onRetry: () => Promise<boolean>;
}

/**
 * Shown when the local service cannot be reached.
 *
 * Deliberately distinct from the setup wizard: a stale service must never look like
 * an empty vault, which is what used to send users into re-initialising it.
 */
export const OfflineView: React.FC<OfflineViewProps> = ({detail, onRetry}) => {
    const [retrying, setRetrying] = useState(false);

    const handleRetry = async () => {
        setRetrying(true);
        try {
            await onRetry();
        } finally {
            setRetrying(false);
        }
    };

    return (
        <div className="flex h-full flex-col items-center justify-center px-6 bg-gradient-to-b from-white to-gray-50">
            <div className="mb-6 flex h-20 w-20 items-center justify-center rounded-2xl bg-amber-50 shadow-inner">
                <AlertTriangle className="h-10 w-10 text-amber-500"/>
            </div>

            <h1 className="text-xl font-bold text-gray-900">本地服务未运行</h1>
            <p className="mt-2 max-w-sm text-center text-sm text-gray-500">
                SecureFox 的后台服务没有响应。密码库数据仍然安全地保存在本机，
                启动服务后即可继续使用。
            </p>

            <div className="mt-5 w-full max-w-sm rounded-xl border border-gray-200 bg-white p-3">
                <div className="flex items-center gap-2 text-xs font-medium text-gray-500">
                    <Terminal className="h-3.5 w-3.5"/>
                    <span>在终端启动</span>
                </div>
                <code className="mt-2 block select-all rounded-lg bg-gray-50 px-3 py-2 font-mono text-xs text-gray-700">
                    sfox service start
                </code>
            </div>

            {detail && (
                <p className="mt-3 max-w-sm break-words text-center text-xs text-gray-400">
                    {detail}
                </p>
            )}

            <button
                onClick={handleRetry}
                disabled={retrying}
                className="mt-6 flex h-11 items-center justify-center gap-2 rounded-xl bg-gradient-to-r from-blue-500 to-indigo-600 px-6 font-medium text-white shadow-lg transition-all hover:shadow-xl disabled:opacity-50"
            >
                <RefreshCw className={`h-4 w-4 ${retrying ? 'animate-spin' : ''}`}/>
                {retrying ? '正在重试...' : '重试连接'}
            </button>
        </div>
    );
};
