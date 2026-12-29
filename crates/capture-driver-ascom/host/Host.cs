// One ASCOM driver per process. Only the STA touches the driver. Driver
// calls can block indefinitely, so the daemon owns all request deadlines.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

sealed class Host
{
    static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = 262144, RecursionLimit = 12 };
    static readonly Stream Output = Console.OpenStandardOutput();
    static readonly Encoding Utf8 = new UTF8Encoding(false, true);
    static readonly int Bits = IntPtr.Size * 8;
    static readonly CultureInfo Culture = CultureInfo.InvariantCulture;
    static readonly string[] Kinds = { "Camera", "Focuser", "FilterWheel", "Telescope", "Rotator", "CoverCalibrator", "Switch" };
    static object Driver;
    static bool ConnectedHere;

    [STAThread]
    static void Main()
    {
        Console.SetOut(TextWriter.Null);
        Thread.CurrentThread.CurrentCulture = Culture;
        Application.SetUnhandledExceptionMode(UnhandledExceptionMode.ThrowException);
        using (Control dispatch = new Control())
        {
            // Create the message queue before the pipe can deliver a call.
            dispatch.CreateControl();
            Thread input = new Thread(delegate() {
                try
                {
                    using (StreamReader reader = new StreamReader(Console.OpenStandardInput(), Utf8))
                    {
                        string line;
                        while ((line = reader.ReadLine()) != null)
                        {
                            if (line.Length > 16384) Environment.Exit(2);
                            dispatch.BeginInvoke(new Action<string>(Run), line);
                        }
                    }
                }
                finally
                {
                    // The daemon died, even if a driver has blocked the STA.
                    Environment.Exit(0);
                }
            });
            input.IsBackground = true;
            input.Start();
            Application.Run();
        }
    }

    static void Respond(object value)
    {
        byte[] bytes = Utf8.GetBytes(Json.Serialize(value) + "\n");
        Output.Write(bytes, 0, bytes.Length);
        Output.Flush();
    }

    public sealed class Request
    {
        public string op { get; set; }
        public string kind { get; set; }
        public string id { get; set; }
        public string key { get; set; }
        public string[] args { get; set; }
        public int width { get; set; }
        public int height { get; set; }
    }

    static void Run(string line)
    {
        try
        {
            Request q = Json.Deserialize<Request>(line);
            object result = null;
            switch (q.op)
            {
                case "list": result = ListDrivers(); break;
                case "session": result = Interactive(); break;
                case "open": Open(q); result = Bits; break;
                case "setup": Invoke("SetupDialog"); break;
                case "connect":
                    if (!(bool)Get("Connected"))
                    {
                        Set("Connected", true);
                        ConnectedHere = true;
                    }
                    result = (bool)Get("Connected");
                    break;
                case "get": result = Read(q.key); break;
                case "indexed": result = Channel(q.key, Int16.Parse(q.args[0], Culture)); break;
                case "put": Change(q.key, q.args); break;
                case "image": Image(q.width, q.height); return;
                case "close": Close(); Application.ExitThread(); break;
                default: throw new ArgumentException("Unknown ASCOM operation");
            }
            Respond(new {ok=true, value=result});
        }
        catch (Exception error)
        {
            Exception e = error.GetBaseException();
            int code = e.HResult;
            // ASCOM NotImplemented, IDispatch member/name not found.
            bool missing = e is NotImplementedException || e is MissingMemberException ||
                code == unchecked((int)0x80040400) || code == unchecked((int)0x80020003) ||
                code == unchecked((int)0x80020006);
            bool lost = code == unchecked((int)0x80040407) || code == unchecked((int)0x80010108) ||
                code == unchecked((int)0x800706BA);
            string message = e.Message;
            if (message.Length > 400) message = message.Substring(0,400);
            Respond(new {ok=false, kind=missing ? "unsupported" : lost ? "lost" : "failed", error=message});
        }
    }

    static bool Interactive()
    {
        return Environment.UserInteractive && Process.GetCurrentProcess().SessionId != 0;
    }

    // The ASCOM profile is shared. In-process registration must exist in
    // this host's registry view. A local EXE server can serve either view.
    static bool Registered(string id)
    {
        RegistryView own = Bits == 64 ? RegistryView.Registry64 : RegistryView.Registry32;
        using (RegistryKey classes = RegistryKey.OpenBaseKey(RegistryHive.ClassesRoot, own))
        using (RegistryKey prog = classes.OpenSubKey(id + @"\CLSID"))
        {
            Guid guid;
            if (prog == null || !Guid.TryParse(prog.GetValue("") as string, out guid)) return false;
            string path = @"CLSID\" + guid.ToString("B") + @"\";
            using (RegistryKey server = classes.OpenSubKey(path + "InprocServer32"))
                if (server != null && server.GetValue("") != null) return true;
            foreach (RegistryView view in new []{RegistryView.Registry32, RegistryView.Registry64})
            using (RegistryKey root = RegistryKey.OpenBaseKey(RegistryHive.ClassesRoot, view))
            using (RegistryKey server = root.OpenSubKey(path + "LocalServer32"))
                if (server != null && server.GetValue("") != null) return true;
            return false;
        }
    }

    static Dictionary<string,string> Drivers(string kind)
    {
        Dictionary<string,string> found = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        if (Array.IndexOf(Kinds, kind) < 0) return found;
        foreach (RegistryView view in new []{RegistryView.Registry32,RegistryView.Registry64})
        using (RegistryKey machine = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine,view))
        using (RegistryKey group = machine.OpenSubKey(@"SOFTWARE\ASCOM\" + kind + " Drivers"))
        {
            if (group == null) continue;
            foreach (string id in group.GetSubKeyNames())
            {
                if (found.Count >= 200) break;
                if (!System.Text.RegularExpressions.Regex.IsMatch(id, @"^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,159}$") || !Registered(id)) continue;
                using (RegistryKey entry = group.OpenSubKey(id))
                {
                    if (entry == null) continue;
                    string name = (entry.GetValue("") as string ?? "").Trim();
                    found[id] = name.Length == 0 || name.Length > 160 ? id : name;
                }
            }
        }
        return found;
    }

    static object ListDrivers()
    {
        List<object> drivers = new List<object>();
        foreach (string kind in Kinds)
            foreach (var entry in Drivers(kind))
                drivers.Add(new {kind=kind, id=entry.Key, name=entry.Value, bits=Bits});
        return drivers;
    }

    static void Open(Request q)
    {
        if (Driver != null) throw new InvalidOperationException("Driver already open");
#if FIXTURE
        Driver = Fixture.Open(q.kind,q.id);
#else
        if (!Interactive()) throw new InvalidOperationException("Sign in to Windows to use an ASCOM driver");
        if (!Drivers(q.kind).ContainsKey(q.id)) throw new InvalidOperationException("Select an installed ASCOM driver of this type and bitness");
        Driver = Activator.CreateInstance(Type.GetTypeFromProgID(q.id,true));
#endif
    }

    static void Close()
    {
        if (Driver == null) return;
        if (ConnectedHere)
        {
            try { Set("Connected",false); } catch (Exception) {}
        }
        try
        {
            IDisposable disposable = Driver as IDisposable;
            if (disposable != null) disposable.Dispose();
        }
        finally
        {
            if (Marshal.IsComObject(Driver)) Marshal.FinalReleaseComObject(Driver);
            Driver = null;
        }
    }

    const BindingFlags Flags = BindingFlags.Instance | BindingFlags.Public | BindingFlags.IgnoreCase;
    static object Get(string key)
    {
        return Driver.GetType().InvokeMember(key, Flags | BindingFlags.GetProperty, null, Driver, null, Culture);
    }
    static void Set(string key,object value)
    {
        Driver.GetType().InvokeMember(key, Flags | BindingFlags.SetProperty, null, Driver, new object[]{value}, Culture);
    }
    static void Invoke(string key,params object[] args)
    {
        // An in-process .NET driver may surface a strongly typed enum.
        if (!Marshal.IsComObject(Driver) && key == "PulseGuide")
        {
            MethodInfo method = Driver.GetType().GetMethod(key, Flags);
            if (method != null)
            {
                Type type = method.GetParameters()[0].ParameterType;
                if (type.IsEnum) args[0] = Enum.ToObject(type,args[0]);
            }
        }
        Driver.GetType().InvokeMember(key, Flags | BindingFlags.InvokeMethod, null, Driver, args, Culture);
    }

    static object Read(string key)
    {
        if (key == "devicestate")
        {
            // COM snapshots are collections of state objects. Read the
            // individual properties through the common ASCOM fallback.
            throw new NotImplementedException();
        }
        return Get(key);
    }

    static object Channel(string key, short id)
    {
        switch (key)
        {
            case "getswitchname": case "canwrite": case "minswitchvalue": case "maxswitchvalue":
            case "switchstep": case "getswitch": case "getswitchvalue":
            case "canasync": case "statechangecomplete":
                return Driver.GetType().InvokeMember(key, Flags | BindingFlags.InvokeMethod, null,
                                                      Driver, new object[]{id}, Culture);
            default: throw new ArgumentException("Unknown switch property");
        }
    }

    static void Change(string key,string[] args)
    {
        switch (key)
        {
            case "gain": case "offset": case "binx": case "biny": case "readoutmode": case "position":
                Set(key, Int16.Parse(args[0],Culture)); break;
            case "numx": case "numy": case "startx": case "starty":
                Set(key, Int32.Parse(args[0],Culture)); break;
            case "cooleron": case "tracking": Set(key, Boolean.Parse(args[0])); break;
            case "setccdtemperature": Set(key, Double.Parse(args[0],Culture)); break;
            case "startexposure": Invoke("StartExposure",Double.Parse(args[0],Culture),Boolean.Parse(args[1])); break;
            case "move": Invoke("Move",Int32.Parse(args[0],Culture)); break;
            case "movemechanical": Invoke("MoveMechanical",Single.Parse(args[0],Culture)); break;
            case "slewtocoordinatesasync": Invoke("SlewToCoordinatesAsync",Double.Parse(args[0],Culture),Double.Parse(args[1],Culture)); break;
            case "pulseguide": Invoke("PulseGuide",Int32.Parse(args[0],Culture),Int32.Parse(args[1],Culture)); break;
            case "setswitch": Invoke("SetSwitch",Int16.Parse(args[0],Culture),Boolean.Parse(args[1])); break;
            case "calibratoron": Invoke("CalibratorOn",Int32.Parse(args[0],Culture)); break;
            case "opencover": case "closecover": case "haltcover": case "calibratoroff":
            case "abortexposure": case "halt": case "abortslew": case "park": case "unpark": case "findhome":
                Invoke(key); break;
            default: throw new NotImplementedException("Unsupported ASCOM command");
        }
    }

    // ASCOM ImageArray is indexed [x,y]. Send little-endian pixels in
    // row order. A short or invalid payload ends the pipe, never a frame.
    static void Image(int w,int h)
    {
        if (w <= 0 || h <= 0 || (long)w * h > 256L*1024*1024)
            throw new ArgumentException("Invalid frame dimensions");
        Array pixels = Get("ImageArray") as Array;
        if (pixels == null || pixels.Rank != 2 || pixels.GetLength(0) != w || pixels.GetLength(1) != h)
            throw new InvalidDataException("Expected a single plane at the requested size");
        Type element = pixels.GetType().GetElementType();
        if (element != typeof(int) && element != typeof(ushort) && element != typeof(short)
            && element != typeof(byte) && element != typeof(object))
            throw new InvalidDataException("Expected integer camera pixels");
        int firstX = pixels.GetLowerBound(0), firstY = pixels.GetLowerBound(1);
        int[,] direct = pixels as int[,];
        int rows = Math.Min(h,Math.Max(1,Math.Min(64,524288/w)));
        ushort[] strip = new ushort[w*rows];
        byte[] bytes = new byte[strip.Length*2];
        Respond(new {ok=true, bytes=(long)w*h*2});
        try
        {
            for (int y = 0; y < h; y += rows)
            {
                int n = Math.Min(rows,h-y);
                for (int x = 0; x < w; x++)
                {
                    for (int row = 0; row < n; row++)
                    {
                        int sx = firstX+x, sy = firstY+y+row;
                        if (direct != null)
                            strip[row*w+x] = checked((ushort)direct[sx,sy]);
                        else
                        {
                            object v = pixels.GetValue(sx,sy);
                            if (!(v is int || v is ushort || v is short || v is byte || v is uint))
                                throw new InvalidDataException();
                            strip[row*w+x] = Convert.ToUInt16(v,Culture);
                        }
                    }
                }
                int count = w*n*2;
                Buffer.BlockCopy(strip,0,bytes,0,count);
                Output.Write(bytes,0,count);
            }
            Output.Flush();
        }
        catch (Exception)
        {
            // Once the header has been sent a JSON error would be pixels.
            Environment.Exit(3);
        }
    }
}
