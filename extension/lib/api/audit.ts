import { apiCall } from './client';
import { API_ENDPOINTS } from '@/utils/constants';
import type { AuditOptions, AuditReport } from '@/types';

/**
 * Fetch a password health report. `offline` skips the HIBP breach lookup entirely.
 * The service runs the checks against its in-memory vault, so this is always fresh.
 */
export async function getAudit(options: AuditOptions = {}): Promise<AuditReport> {
    const params = new URLSearchParams();
    if (options.offline) params.set('offline', '1');
    if (options.only?.length) params.set('only', options.only.join(','));
    if (options.minAge !== undefined) params.set('min_age', String(options.minAge));
    const qs = params.toString();
    return apiCall<AuditReport>('get', `${API_ENDPOINTS.AUDIT}${qs ? `?${qs}` : ''}`);
}
