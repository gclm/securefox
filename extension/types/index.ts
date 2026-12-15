// Vault types (Bitwarden compatible)
export interface Vault {
    encrypted: boolean;
    folders: Folder[];
    items: Item[];
    version: string;
    sync_time: number;
}

export interface Folder {
    id: string;
    name: string;
}

export enum ItemType {
    Login = 1,
    SecureNote = 2,
    Card = 3,
    Identity = 4,
}

export enum FieldType {
    Text = 0,
    Hidden = 1,
    Boolean = 2,
}

export enum UriMatchType {
    Domain = 0,
    Host = 1,
    StartsWith = 2,
    Exact = 3,
    RegularExpression = 4,
    Never = 5,
}

export interface Item {
    id: string;
    type: ItemType;
    name: string;
    folderId?: string;
    favorite: boolean;
    notes?: string;
    login?: LoginItem;
    card?: CardItem;
    identity?: IdentityItem;
    secureNote?: SecureNoteItem;
    fields?: CustomField[];
    reprompt?: number;
    passwordHistory?: PasswordHistoryEntry[];
    creationDate: string;
    revisionDate: string;
}

/** A previously used password (Bitwarden-compatible `passwordHistory` entry). */
export interface PasswordHistoryEntry {
    password: string;
    lastUsedDate: string;
}

export interface LoginItem {
    username?: string;
    password?: string;
    totp?: string;
    uris?: Array<{
        uri: string;
        match?: UriMatchType;
    }>;
}

export interface CardItem {
    cardholderName?: string;
    number?: string;
    expMonth?: string;
    expYear?: string;
    code?: string;
    brand?: string;
}

export interface IdentityItem {
    title?: string;
    firstName?: string;
    middleName?: string;
    lastName?: string;
    email?: string;
    phone?: string;
    address1?: string;
    address2?: string;
    city?: string;
    state?: string;
    postalCode?: string;
    country?: string;
}

export interface SecureNoteItem {
    type: number; // 0 = Generic
}

export interface CustomField {
    name: string;
    value: string;
    type: FieldType;
}

// Status response type (mirrors `GET /api/status`)
//
// `status` is the authoritative field: `offline` is decided client-side when this
// request fails, so the server never returns it.
export type VaultStatus = 'unconfigured' | 'locked' | 'unlocked';

export interface StatusResponse {
    status: VaultStatus;
    service: string;
    version: string;
    vaultExists: boolean;
    locked: boolean;
    sessionValid: boolean;
    keychainUnlockEnabled?: boolean;
    lastSync?: string | null;
    remoteUrl?: string | null;
}

// API types
export interface UnlockRequest {
    password: string;
}

export interface UnlockResponse {
    success: boolean;
    token?: string;
    message?: string;
    vault_summary?: {
        items_count: number;
        folders_count: number;
    };
}

export interface CreateEntryRequest {
    name: string;
    type: ItemType;
    login?: LoginItem;
    card?: CardItem;
    identity?: IdentityItem;
    notes?: string;
    folderId?: string;
}

export interface UpdateEntryRequest extends CreateEntryRequest {
    id: string;
}

export interface SearchEntriesRequest {
    query?: string;
    domain?: string;
    folder_id?: string;
}

export interface TOTPResponse {
    code: string;
    ttl: number;
}

// Session types
export interface Session {
    token: string;
    locked: boolean;
}

// Sync types
export type SyncState =
    | 'conflicted'
    | 'error'
    | 'unconfigured'
    | 'unknown'
    | 'diverged'
    | 'local-ahead'
    | 'remote-ahead'
    | 'clean';

export interface SyncStatusResponse {
    state: SyncState;
    configured: boolean;
    remoteUrl?: string | null;
    syncEnabled: boolean;
    syncMode?: string | null;
    ahead: number;
    behind: number;
    dirtyFiles: number;
    hasLocalChanges: boolean | null;
    hasRemoteUpdates: boolean | null;
    conflicts?: string[];
    lastError?: string | null;
    lastSync?: string | null;
}

export interface SyncResponse {
    success: boolean;
    message: string;
    items_synced: number;
    pulled?: boolean;
    pushed?: boolean;
    error?: string;
}

export interface CloneRequest {
    remote_url: string;
}

export interface CloneResponse {
    success: boolean;
    message: string;
    vault_path: string;
}

// UI types
export interface Notification {
    id: string;
    type: 'success' | 'error' | 'info' | 'warning';
    title: string;
    message?: string;
    duration?: number;
}
// Audit (mirrors securefox_core::audit; camelCase)
export type AuditCheck = 'breached' | 'reused' | 'weak' | 'stale' | 'no2fa';
export type AuditSeverity = 'high' | 'medium' | 'low';

export interface AuditFinding {
    severity: AuditSeverity;
    kind: AuditCheck;
    itemId: string;
    itemName: string;
    site: string;
    username: string;
    detail: string;
}

export interface AuditReuseMember {
    itemId: string;
    itemName: string;
    site: string;
    username: string;
}

export interface AuditReuseGroup {
    count: number;
    members: AuditReuseMember[];
}

export interface AuditReport {
    scanned: number;
    total: number;
    breached: AuditFinding[];
    reused: AuditReuseGroup[];
    weak: AuditFinding[];
    stale: AuditFinding[];
    no2fa: AuditFinding[];
    breachLookup: 'off' | 'hibp-k-anonymity';
}

export interface AuditOptions {
    offline?: boolean;
    only?: AuditCheck[];
    minAge?: number;
}

// Streaming audit (POST /api/audit + WS)
export interface AuditStart {
    taskId: string;
    /** The four offline checks, ready to render immediately. */
    offline: AuditReport;
    /** One-shot ticket for `ws://…/ws?ticket=…`; 60s TTL, consumed on connect. */
    wsTicket: string;
}

export type AuditWsEvent =
    | { type: 'audit.started' }
    | { type: 'progress'; done: number; total: number }
    | { type: 'finding'; itemId: string; itemName: string; site: string; username: string; severity: AuditSeverity; kind: AuditCheck; detail: string }
    | { type: 'audit.done'; report: AuditReport }
    | { type: 'audit.error'; message: string };
