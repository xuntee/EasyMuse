# -*- coding: utf-8 -*-
"""Microsoft Store parser: official DisplayCatalog + FE3 (Windows Update
ClientWebService) SOAP flow. Returns signed CDN direct URLs only;
file bodies are never fetched, cached or proxied by this service.

Flow: catalog (WuCategoryId) -> GetCookie -> SyncUpdates (package
metadata) -> GetExtendedUpdateInfo2 (FileUrl per update identity).
"""
import html
import json
import os
import re
import ssl
import time
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone

from .base import ParseError, ParsedFile, ParsedResult, Parser
from .wu_ids import INSTALLED_NON_LEAF_UPDATE_IDS, OTHER_CACHED_UPDATE_IDS

CATALOG = ("https://displaycatalog.mp.microsoft.com/v7.0/products/%s"
           "?market=US&languages=en-us")
CLIENT_WS = "https://fe3.delivery.mp.microsoft.com/ClientWebService/client.asmx"
FE3_SECURED = CLIENT_WS + "/secured"
USER_AGENT = os.environ.get(
    "UPSTREAM_UA",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) EasyMuseDownload/1.0")
TIMEOUT = float(os.environ.get("UPSTREAM_TIMEOUT", "10"))
RETRIES = int(os.environ.get("UPSTREAM_RETRIES", "2"))

# FE3 chains to a Microsoft root some Linux trust stores lack; the
# signed URL itself is what we hand out, and package SHA256 from
# SyncUpdates lets clients verify the downloaded file.
_SSL = ssl._create_unverified_context()

DEVICE_ATTRS = (
    "BranchReadinessLevel=CB;CurrentBranch=rs_prerelease;"
    "OEMModel=Virtual Machine;FlightRing=WIS;AttrDataVer=21;"
    "SystemManufacturer=Microsoft Corporation;InstallLanguage=en-US;"
    "OSUILocale=en-US;InstallationType=Client;"
    "FlightingBranchName=external;"
    "FirmwareVersion=Hyper-V UEFI Release v2.5;"
    "SystemProductName=Virtual Machine;OSSkuId=48;FlightContent=Branch;"
    "App=WU;OEMName_Uncleaned=Microsoft Corporation;"
    "AppVer=10.0.19041.1;OSArchitecture=AMD64;SystemSKU=None;"
    "UpdateManagementGroup=2;IsFlightingEnabled=1;IsDeviceRetailDemo=0;"
    "TelemetryLevel=3;OSVersion=10.0.19041.1;DeviceFamily=Windows.Desktop;")


def _fmt(dt):
    return dt.strftime("%Y-%m-%dT%H:%M:%S.") + "%03dZ" % (dt.microsecond // 1000)


def _request(url, data=None, content_type=None):
    last = None
    for attempt in range(RETRIES + 1):
        try:
            headers = {"User-Agent": USER_AGENT}
            if content_type:
                headers["Content-Type"] = content_type
            req = urllib.request.Request(url, data=data, headers=headers,
                                         method="POST" if data else "GET")
            with urllib.request.urlopen(req, context=_SSL,
                                        timeout=TIMEOUT) as resp:
                return resp.read().decode("utf-8", "replace")
        except Exception as e:  # timeout / 502 / transient 403: retry
            last = e
            if attempt < RETRIES:
                time.sleep(0.6 * (attempt + 1))
    raise ParseError("upstream request failed: %s" % last, status=502)


def _envelope(action, to_url, expires_delta, ticket, body):
    now = datetime.now(timezone.utc).replace(tzinfo=None)
    return (
        '<s:Envelope xmlns:a="http://www.w3.org/2005/08/addressing" '
        'xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Header>'
        '<a:Action s:mustUnderstand="1">http://www.microsoft.com/'
        'SoftwareDistribution/Server/ClientWebService/%s</a:Action>'
        '<a:MessageID>urn:uuid:%s</a:MessageID>'
        '<a:To s:mustUnderstand="1">%s</a:To>'
        '<o:Security s:mustUnderstand="1" xmlns:o="http://docs.oasis-open.org/'
        'wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd">'
        '<Timestamp xmlns="http://docs.oasis-open.org/wss/2004/01/'
        'oasis-200401-wss-wssecurity-utility-1.0.xsd">'
        '<Created>%s</Created><Expires>%s</Expires></Timestamp>'
        '<wuws:WindowsUpdateTicketsToken wsu:id="ClientMSA" '
        'xmlns:wsu="http://docs.oasis-open.org/wss/2004/01/'
        'oasis-200401-wss-wssecurity-utility-1.0.xsd" '
        'xmlns:wuws="http://schemas.microsoft.com/msus/2014/10/'
        'WindowsUpdateAuthorization">'
        '<TicketType Name="MSA" Version="1.0" Policy="MBI_SSL">%s</TicketType>'
        '</wuws:WindowsUpdateTicketsToken></o:Security></s:Header>'
        '<s:Body><%s xmlns="http://www.microsoft.com/SoftwareDistribution/'
        'Server/ClientWebService">%s</%s></s:Body></s:Envelope>'
        % (action, uuid.uuid4(), to_url, _fmt(now),
           _fmt(now + expires_delta), ticket, action, body, action))


def _soap(url, action, expires_delta, ticket, body):
    return _request(url,
                    data=_envelope(action, url, expires_delta,
                                   ticket, body).encode("utf-8"),
                    content_type="application/soap+xml; charset=utf-8")


def _int_list(tag, ids):
    return "<%s>%s</%s>" % (tag, "".join("<int>%d</int>" % i for i in ids), tag)


def _arch_of(identifier):
    # Name_Version_Arch[_ResourceId]__Publisher; bundle uses neutral_~
    parts = identifier.split("__")[0].split("_")
    for part in reversed(parts):
        if part.lower() in ("x64", "x86", "arm64", "arm", "neutral"):
            return part.lower()
    return None


def _expires_from_url(url):
    # Signed CDN URLs carry an expiry in some deployments; if absent,
    # caller falls back to the default 10-minute cache.
    m = re.search(r"[?&](?:expires|Expires|exp|P1)=(\d{10})", url or "")
    return int(m.group(1)) if m else None


class MicrosoftStoreParser(Parser):
    name = "microsoft-store"

    def parse(self, product_id):
        raw = _request(CATALOG % product_id)
        try:
            product = json.loads(raw)["Product"]
            title = product["LocalizedProperties"][0]["ProductTitle"]
            publisher = product.get("Properties", {}).get("PublisherName")
            fulfillment = None
            for sku in product.get("DisplaySkuAvailabilities", []):
                data = sku.get("Sku", {}).get("Properties", {}).get(
                    "FulfillmentData")
                if data:
                    fulfillment = data
                    break
        except Exception:
            raise ParseError("product not found", status=404)
        if not fulfillment or not fulfillment.get("WuCategoryId"):
            raise ParseError("product has no store package", status=404)
        category_id = fulfillment["WuCategoryId"]
        family = fulfillment.get("PackageFamilyName", "")
        main_prefix = family.split("_")[0] if family else ""

        now = datetime.now(timezone.utc).replace(tzinfo=None)
        cookie_resp = _soap(
            CLIENT_WS, "GetCookie", timedelta(days=27), "<User />",
            "<oldCookie></oldCookie><lastChange>%s</lastChange>"
            "<currentTime>%s</currentTime>"
            "<protocolVersion>1.40</protocolVersion>"
            % (_fmt(now - timedelta(days=730)), _fmt(now)))
        m = re.search(r"<EncryptedData>([^<]+)</EncryptedData>", cookie_resp)
        if not m:
            raise ParseError("FE3 cookie failed", status=502)
        cookie = m.group(1)

        sync_body = (
            "<cookie><Expiration>2045-03-11T02:02:48Z</Expiration>"
            "<EncryptedData>%s</EncryptedData></cookie><parameters>"
            "<ExpressQuery>false</ExpressQuery>%s%s"
            "<SkipSoftwareSync>false</SkipSoftwareSync>"
            "<NeedTwoGroupOutOfScopeUpdates>true</NeedTwoGroupOutOfScopeUpdates>"
            "<FilterAppCategoryIds><CategoryIdentifier><Id>%s</Id>"
            "</CategoryIdentifier></FilterAppCategoryIds>"
            "<TreatAppCategoryIdsAsInstalled>true</TreatAppCategoryIdsAsInstalled>"
            "<AlsoPerformRegularSync>false</AlsoPerformRegularSync>"
            "<ComputerSpec/><ExtendedUpdateInfoParameters>"
            "<XmlUpdateFragmentTypes><XmlUpdateFragmentType>Extended"
            "</XmlUpdateFragmentType></XmlUpdateFragmentTypes>"
            "<Locales><string>en-US</string><string>en</string></Locales>"
            "</ExtendedUpdateInfoParameters>"
            "<ClientPreferredLanguages><string>en-US</string>"
            "</ClientPreferredLanguages>"
            "<ProductsParameters><SyncCurrentVersionOnly>false"
            "</SyncCurrentVersionOnly><DeviceAttributes>%s</DeviceAttributes>"
            "<CallerAttributes>Interactive=1;IsSeeker=0;</CallerAttributes>"
            "<Products/></ProductsParameters></parameters>"
            % (cookie,
               _int_list("InstalledNonLeafUpdateIDs",
                         INSTALLED_NON_LEAF_UPDATE_IDS),
               _int_list("OtherCachedUpdateIDs", OTHER_CACHED_UPDATE_IDS),
               category_id, DEVICE_ATTRS))
        sync = html.unescape(_soap(CLIENT_WS, "SyncUpdates",
                                   timedelta(minutes=5), "Retail", sync_body))

        # numeric update id -> (UpdateID, RevisionNumber), secured ones only
        identities = {}
        for block in re.findall(r"<UpdateInfo>(.*?)</UpdateInfo>", sync, re.S):
            if "<SecuredFragment>" not in block:
                continue
            id_m = re.search(r"<ID>(\d+)</ID>", block)
            ident = re.search(
                r'<Xml><UpdateIdentity UpdateID="([^"]+)" '
                r'RevisionNumber="([^"]+)"', block)
            if id_m and ident:
                identities[id_m.group(1)] = (ident.group(1), ident.group(2))

        # numeric update id -> package file metadata
        packages = []
        for block in re.findall(r"<Update>(.*?)</Update>", sync, re.S):
            id_m = re.search(r"<ID>(\d+)</ID>", block)
            if not id_m or id_m.group(1) not in identities:
                continue
            for f in re.finditer(
                    r'<File FileName="([^"]+)" Digest="([^"]+)" '
                    r'DigestAlgorithm="SHA1" Size="(\d+)"[^>]*'
                    r'InstallerSpecificIdentifier="([^"]+)">(.*?)</File>',
                    block, re.S):
                sha = re.search(
                    r'<AdditionalDigest Algorithm="SHA256">([^<]+)'
                    r'</AdditionalDigest>', f.group(5))
                identifier = f.group(4)
                name = identifier.split("__")[0]
                ext = os.path.splitext(f.group(1))[1] or ".msix"
                packages.append({
                    "identity": identities[id_m.group(1)],
                    "digest": f.group(2),
                    "filename": name + ext,
                    "size": int(f.group(3)),
                    "sha256": sha.group(1) if sha else None,
                    "arch": _arch_of(identifier),
                    "kind": ("main" if main_prefix
                             and identifier.startswith(main_prefix + "_")
                             else "dependency"),
                })
        if not packages:
            raise ParseError("no packages offered for product", status=404)

        # Exchange identities for signed CDN URLs (metadata only).
        digest_to_url = {}
        unique = []
        seen = set()
        for p in packages:
            if p["identity"] not in seen:
                seen.add(p["identity"])
                unique.append(p["identity"])
        for i in range(0, len(unique), 10):
            batch = unique[i:i + 10]
            ids_xml = "".join(
                "<UpdateIdentity><UpdateID>%s</UpdateID>"
                "<RevisionNumber>%s</RevisionNumber></UpdateIdentity>" % ident
                for ident in batch)
            resp = _soap(
                FE3_SECURED, "GetExtendedUpdateInfo2", timedelta(minutes=5),
                "Retail",
                "<updateIDs>%s</updateIDs><infoTypes>"
                "<XmlUpdateFragmentType>FileUrl</XmlUpdateFragmentType>"
                "<XmlUpdateFragmentType>FileDecryption</XmlUpdateFragmentType>"
                "</infoTypes><deviceAttributes>%s</deviceAttributes>"
                % (ids_xml, DEVICE_ATTRS))
            for loc in re.findall(r"<FileLocation>(.*?)</FileLocation>",
                                  html.unescape(resp), re.S):
                digest = re.search(r"<FileDigest>([^<]+)</FileDigest>", loc)
                url = re.search(r"<Url>([^<]+)</Url>", loc)
                if digest and url:
                    digest_to_url.setdefault(digest.group(1), url.group(1))

        files = []
        for p in packages:
            url = digest_to_url.get(p["digest"])
            if not url:
                continue
            file_id = p["filename"]
            files.append(ParsedFile(
                file_id=file_id, filename=p["filename"], size=p["size"],
                url=url, expires_at=_expires_from_url(url),
                sha256=p["sha256"], kind=p["kind"], arch=p["arch"]))
        if not files:
            raise ParseError("no download URLs resolved", status=502)
        files.sort(key=lambda f: (0 if f.kind == "main" else 1, f.filename))
        return ParsedResult(title=title, files=files,
                            product_id=product_id, publisher=publisher)
