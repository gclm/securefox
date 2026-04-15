import {create} from 'zustand';
import {Session} from '@/types';
import * as authApi from '@/lib/api/auth';
import {MESSAGE_TYPES, STORAGE_KEYS} from '@/utils/constants';

interface AuthState {
    // State
    session: Session | null;
    isUnlocked: boolean;
    isLoading: boolean;
    error: string | null;
    loginAttempts: number;

    // Actions
    unlock: (password: string) => Promise<boolean>;
    lock: () => Promise<void>;
    checkSession: () => Promise<void>;
    clearError: () => void;
}

const useAuthStore = create<AuthState>((set, get) => ({
    // Initial state
    session: null,
    isUnlocked: false,
    isLoading: false,
    error: null,
    loginAttempts: 0,

    // Unlock vault
    unlock: async (password: string) => {
        set({isLoading: true, error: null});

        try {
            const response = await authApi.unlock(password);

            if (response.success) {
                const storage = await chrome.storage.local.get(STORAGE_KEYS.SESSION);
                const session = storage[STORAGE_KEYS.SESSION] as Session;

                set({
                    session,
                    isUnlocked: true,
                    isLoading: false,
                    loginAttempts: 0,
                    error: null,
                });

                // Notify other parts of extension
                chrome.runtime.sendMessage({
                    type: 'VAULT_UNLOCKED',
                }).catch(() => {
                });

                return true;
            } else {
                set(state => ({
                    error: response.message || 'Invalid password',
                    isLoading: false,
                    loginAttempts: state.loginAttempts + 1,
                }));
                return false;
            }
        } catch (error: any) {
            set(state => ({
                error: error.message || 'Failed to unlock vault',
                isLoading: false,
                loginAttempts: state.loginAttempts + 1,
            }));
            return false;
        }
    },

    // Lock vault
    lock: async () => {
        set({isLoading: true});

        try {
            await authApi.lock();

            set({
                session: null,
                isUnlocked: false,
                isLoading: false,
            });

            // Notify other parts
            chrome.runtime.sendMessage({
                type: 'VAULT_LOCKED',
            }).catch(() => {
            });
        } catch (error: any) {
            set({
                error: error.message || 'Failed to lock vault',
                isLoading: false,
            });
        }
    },

    // Check current session — 向后端验证 token 有效性
    checkSession: async () => {
        try {
            // 第一步：快速短路，本地无 token 直接判定锁定
            const session = await authApi.getSession();
            if (!session || !session.token) {
                set({session: null, isUnlocked: false});
                return;
            }

            // 第二步：向后端验证 token（调用 /api/ping，触发 session refresh）
            const ok = await authApi.ping();
            if (ok) {
                set({session, isUnlocked: true});
                return;
            }

            // ping 失败，用 /api/status 判断后端状态
            try {
                const status = await authApi.getStatus();
                if (status.locked) {
                    // 后端在运行但 vault 已锁 — 清除本地过期 session
                    await authApi.clearSession();
                    set({session: null, isUnlocked: false});
                } else {
                    // 后端在运行，vault 未锁，ping 失败可能是网络抖动 — 信任本地
                    set({session, isUnlocked: true});
                }
            } catch {
                // status 也调不通 — 后端完全不可达，保持本地状态避免误锁
                set({session, isUnlocked: true});
            }
        } catch {
            set({session: null, isUnlocked: false});
        }
    },

    // Clear error
    clearError: () => {
        set({error: null});
    },
}));

// 监听来自 background / 401 拦截器的锁定/解锁消息，同步 zustand 状态
if (typeof chrome !== 'undefined' && chrome.runtime?.onMessage) {
    chrome.runtime.onMessage.addListener((message) => {
        if (message.type === MESSAGE_TYPES.VAULT_LOCKED) {
            useAuthStore.setState({session: null, isUnlocked: false});
        }
    });
}

export default useAuthStore;