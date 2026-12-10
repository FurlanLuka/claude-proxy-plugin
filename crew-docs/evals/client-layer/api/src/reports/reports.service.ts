import { db } from '../lib/db';
import { signedUrl } from '../lib/storage';

const KINDS = ['activity', 'proficiency', 'seats'];
const MAX_RANGE_DAYS = 366;

export const listForOrganization = async (organizationId: string) => {
    return db.query('select * from reports where organization_id = $1 order by created_at desc', [organizationId]);
};

/** A report covers at most a year and is built in the background; the row starts as pending. */
export const requestReport = async (organizationId: string, kind: string, from: string, to: string) => {
    if (!KINDS.includes(kind)) {
        throw new Error('unknown report kind');
    }

    const days = (new Date(to).getTime() - new Date(from).getTime()) / 86_400_000;

    if (days <= 0 || days > MAX_RANGE_DAYS) {
        throw new Error('a report covers between one day and one year');
    }

    return db.insert('reports', { organizationId, kind, from, to, status: 'pending' });
};

/** Only a finished report can be downloaded, and the link expires after ten minutes. */
export const downloadLink = async (organizationId: string, reportId: string) => {
    const report = await db.find('reports', reportId);

    if (report.organizationId !== organizationId || report.status !== 'ready') {
        throw new Error('report is not ready');
    }

    return signedUrl(report.filePath, 600);
};
