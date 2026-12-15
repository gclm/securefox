import React, {useCallback, useEffect, useState} from 'react';
import {UnlockForm} from '@/components/UnlockForm';
import {MainView} from '@/components/MainView';
import {Notifications} from '@/components/Notifications';
import {SetupView} from '@/components/SetupView';
import {OfflineView} from '@/components/OfflineView';
import {useAuthStore, useUIStore} from '@/store';
import {getStatus} from '@/lib/api';
import './globals.css';

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Turn a transport-level error into something a user can act on.
 *
 * The raw axios message for a refused connection is literally "Network Error",
 * which told the user nothing beyond what the heading already said.
 */
const describeProbeError = (error: any): string | undefined => {
    const raw = String(error?.message ?? '').trim();
    if (!raw) {
        return undefined;
    }

    if (/network error/i.test(raw)) {
        return '无法连接到 127.0.0.1:8787';
    }
    if (/timeout/i.test(raw)) {
        return '连接本地服务超时';
    }

    // Anything else is unexpected; keep it but cap the length so it cannot wreck the layout.
    return raw.length > 120 ? `${raw.slice(0, 120)}…` : raw;
};

/**
 * Connection states, resolved from a single `/api/status` call.
 *
 * `offline` is decided here rather than by the server: if the request never lands,
 * the vault is unreachable, not uninitialised.
 */
type Connection = 'probing' | 'offline' | 'ready';

function App() {
    const {isUnlocked, checkSession} = useAuthStore();
    const {setAddItemModalOpen} = useUIStore();
    const [pendingAddItem, setPendingAddItem] = useState<any>(null);

    const [connection, setConnection] = useState<Connection>('probing');
    const [connectionDetail, setConnectionDetail] = useState<string>();
    const [vaultExists, setVaultExists] = useState<boolean | null>(null);
    const [isInitializing, setIsInitializing] = useState(true);

    /**
     * Probe the service, retrying briefly so a slow start-up is not mistaken for a
     * crash. Returns true when the service answered.
     */
    const probe = useCallback(async (): Promise<boolean> => {
        let lastError = '';

        for (let attempt = 0; attempt < 3; attempt += 1) {
            try {
                const status = await getStatus();
                setVaultExists(status.vaultExists);
                setConnectionDetail(undefined);
                setConnection('ready');

                // A 401 during the probe simply means the session expired; the
                // store downgrades to the unlock screen.
                await checkSession();
                return true;
            } catch (error: any) {
                lastError = describeProbeError(error) || '';
                if (attempt < 2) {
                    await sleep(150 * Math.pow(2, attempt));
                }
            }
        }

        setConnectionDetail(lastError);
        setConnection('offline');
        return false;
    }, [checkSession]);

    useEffect(() => {
        let cancelled = false;

        (async () => {
            await probe();
            if (!cancelled) {
                setIsInitializing(false);
            }
        })();

        return () => {
            cancelled = true;
        };
    }, [probe]);

    // Handle a queued action (e.g. "save this site") once the vault is usable.
    useEffect(() => {
        if (!isUnlocked) {
            return;
        }

        chrome.storage.local.get(['pendingAction', 'pendingAddItem']).then((result) => {
            if (result.pendingAction === 'openAddModal') {
                setPendingAddItem(result.pendingAddItem || null);
                setAddItemModalOpen(true);
                chrome.storage.local.remove(['pendingAction', 'pendingAddItem']);
            }
        });
    }, [isUnlocked, setAddItemModalOpen]);

    if (isInitializing) {
        return (
            <div className="flex h-screen w-full items-center justify-center overflow-hidden bg-background">
                <div className="text-center">
                    <div className="relative mx-auto h-16 w-16">
                        <div className="h-16 w-16 rounded-full border-4 border-gray-200"/>
                        <div className="absolute left-0 top-0 h-16 w-16 animate-spin rounded-full border-4 border-blue-500 border-t-transparent"/>
                    </div>
                    <p className="mt-4 text-sm font-medium text-gray-600">加载中...</p>
                </div>
            </div>
        );
    }

    return (
        <div className="h-screen w-full overflow-hidden bg-background">
            {connection === 'offline' ? (
                <OfflineView
                    detail={connectionDetail}
                    onRetry={async () => {
                        setConnection('probing');
                        setIsInitializing(true);
                        const ok = await probe();
                        setIsInitializing(false);
                        return ok;
                    }}
                />
            ) : isUnlocked ? (
                <MainView
                    pendingAddItem={pendingAddItem}
                    onPendingItemUsed={() => setPendingAddItem(null)}
                />
            ) : vaultExists === false ? (
                <div className="flex h-full w-full items-center justify-center">
                    <SetupView
                        onVaultReady={() => {
                            setVaultExists(true);
                            checkSession();
                        }}
                        onSkipToUnlock={() => setVaultExists(true)}
                    />
                </div>
            ) : (
                <div className="flex h-full w-full items-center justify-center">
                    <UnlockForm/>
                </div>
            )}
            <Notifications/>
        </div>
    );
}

export default App;
