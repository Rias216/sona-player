using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

// Windows Core Audio meters are per session. Filter by owner so other music
// playing on the machine cannot make a silent benchmark appear successful.
public static class SonaAudioMeter {
    [ComImport,Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class DeviceEnumerator {}
    [ComImport,Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Devices {
        void EnumAudioEndpoints(int flow,int mask,out IntPtr coll);
        void GetDefaultAudioEndpoint(int flow,int role,out Device endpoint);
    }
    [ComImport,Guid("D666063F-1587-4E43-81F1-B948E807363F"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Device {
        void Activate(ref Guid id,uint context,IntPtr activation,[MarshalAs(UnmanagedType.IUnknown)] out object manager);
    }
    [ComImport,Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Manager {
        void GetAudioSessionControl(IntPtr id,uint flags,out IntPtr control);
        void GetSimpleAudioVolume(IntPtr id,uint flags,out IntPtr volume);
        void GetSessionEnumerator(out Sessions sessions);
    }
    [ComImport,Guid("E2F5BB11-0570-40CA-ACDD-3AA01277DEE8"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Sessions {void GetCount(out int count);void GetSession(int index,[MarshalAs(UnmanagedType.IUnknown)] out object session);}
    [ComImport,Guid("BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Control {
        void GetState(out int state);void GetDisplayName(out IntPtr name);void SetDisplayName(IntPtr name,IntPtr guid);
        void GetIconPath(out IntPtr path);void SetIconPath(IntPtr path,IntPtr guid);
        void GetGroupingParam(out Guid group);void SetGroupingParam(IntPtr group,IntPtr context);
        void RegisterAudioSessionNotification(IntPtr events);void UnregisterAudioSessionNotification(IntPtr events);
        void GetSessionIdentifier(out IntPtr text);void GetSessionInstanceIdentifier(out IntPtr text);
        [PreserveSig]int GetProcessId(out uint pid);
    }
    [ComImport,Guid("C02216F6-8C67-4B5B-9D00-D008E73E0064"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface Meter {void GetPeakValue(out float peak);}
    public static double Peak(int[] processIds) {
        var ids=new HashSet<int>(processIds);
        var enumerator=(Devices)new DeviceEnumerator();
        Device endpoint=null;object manager=null;Sessions sessions=null;
        try {
            enumerator.GetDefaultAudioEndpoint(0,1,out endpoint);
            var iid=typeof(Manager).GUID;
            endpoint.Activate(ref iid,23,IntPtr.Zero,out manager);
            ((Manager)manager).GetSessionEnumerator(out sessions);
            int count;sessions.GetCount(out count);
            double peak=-1;
            for(int i=0;i<count;i++){
                object s;sessions.GetSession(i,out s);
                try {
                    uint pid;((Control)s).GetProcessId(out pid);
                    if(ids.Contains((int)pid)){float v;((Meter)s).GetPeakValue(out v);peak=Math.Max(peak,v);}
                }finally{Marshal.ReleaseComObject(s);}
            }
            return peak;
        } finally {
            if(sessions!=null)Marshal.ReleaseComObject(sessions);
            if(manager!=null)Marshal.ReleaseComObject(manager);
            if(endpoint!=null)Marshal.ReleaseComObject(endpoint);
            Marshal.ReleaseComObject(enumerator);
        }
    }
}

