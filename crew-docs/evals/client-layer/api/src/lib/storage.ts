import { Storage } from '@google-cloud/storage';

const bucket = new Storage().bucket(process.env.REPORTS_BUCKET ?? 'reports');

export const signedUrl = async (path: string, seconds: number) => {
    const [url] = await bucket.file(path).getSignedUrl({ action: 'read', expires: Date.now() + seconds * 1000 });

    return url;
};
