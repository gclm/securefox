import {apiCall} from './client';
import {API_BASE_URL, API_ENDPOINTS} from '@/utils/constants';
import type {AuditCheck, AuditOptions, AuditReport, AuditStart, AuditWsEvent} from '@/types';

/**
 * Fetch a complete report in one call. Fine for `offline` and small vaults.
 */
export async function getAudit(options: AuditOptions = {}): Promise<AuditReport> {
    const qs = auditQuery(options);
    return apiCall<AuditReport>('get', `${API_ENDPOINTS.AUDIT}${qs ? `?${qs}` : ''}`);
}

/**
 * Start a streaming audit: returns the offline half at once plus a ticket for the
 * WebSocket. The breach half streams over `subscribeAudit`.
 */
export async function startAudit(options: AuditOptions = {}): Promise<AuditStart> {
    const qs = auditQuery(options);
    return apiCall<AuditStart>('post', `${API_ENDPOINTS.AUDIT}${qs ? `?${qs}` : ''}`);
}

/**
 * Subscribe to one audit task. `onEvent` receives every event in order; the socket
 * closes itself after `audit.done` / `audit.error`. Returns a close function.
 *
 * The ticket is one-shot, so a reconnect needs a fresh `startAudit` — callers should
 * treat a drop as "restart", not "resume".
 */
export function subscribeAudit(
    ticket: string,
    onEvent: (event: AuditWsEvent) => void,
    onClose: () => void,
): () => void {
    const base = API_BASE_URL.replace(/^http/, 'ws');
    const socket = new WebSocket(`${base}/ws?ticket=${encodeURIComponent(ticket)}`);
    let closed = false;
    socket.onmessage = (message) => {
        try {
            onEvent(JSON.parse(message.data as string));
        } catch {
            // Ignore malformed frames rather than tear down the stream.
        }
    };
    socket.onclose = () => {
        if (!closed) {
            closed = true;
            onClose();
        }
    };
    socket.onerror = () => {
        socket.close();
    };
    return () => {
        if (!closed) {
            closed = true;
            socket.close();
        }
    };
}

function auditQuery(options: AuditOptions): string {
    const params = new URLSearchParams();
    if (options.offline) params.set('offline', '1');
    if (options.only?.length) params.set('only', options.only.join(','));
    if (options.minAge !== undefined) params.set('min_age', String(options.minAge));
    return params.toString();
}
